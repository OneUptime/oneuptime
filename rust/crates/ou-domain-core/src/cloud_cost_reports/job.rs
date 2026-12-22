//! `Cloud:SendCloudCostReports` (`CloudCostReportSchedule`): every minute,
//! the reports that are on and due - at most [`REPORTS_PER_TICK`] of them,
//! the longest due first - are each claimed by moving their `nextSendAt` to
//! their next send, so only one worker sends them, then sent as they stood
//! when they fell due, and what the send did is kept as `lastSendResult`.
//! `lastSentAt` moves only when the report reached someone.

use super::sender::{ReportSender, SendResult};
use chrono::{DateTime, Utc};
use ou_model_hooks::report_schedule::{date_value, next_send_after_due};
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

/// The most reports one run sends (`CLOUD_COST_REPORTS_PER_TICK`).
pub const REPORTS_PER_TICK: i64 = 20;

/// A report that fell due, as the job reads it.
#[derive(Debug, Clone)]
struct DueReport {
    id: Uuid,
    next_send_at: DateTime<Utc>,
    recurring_interval: Option<Value>,
    send_first_report_at: Option<DateTime<Utc>>,
    timezone: Option<String>,
}

/// Sends the reports that are due at `now` (`sendDue`): how many were sent.
/// One that fails is logged, and the rest are still sent.
pub async fn send_due(
    sender: &ReportSender,
    now: DateTime<Utc>,
    deadline: Option<&JobDeadline>,
) -> Result<u64, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "nextSendAt", "recurringInterval", "sendFirstReportAt", "timezone"
        FROM "CloudCostReport"
        WHERE "isEnabled" = TRUE AND "nextSendAt" <= $1 AND "deletedAt" IS NULL
        ORDER BY "nextSendAt" ASC
        LIMIT $2"#,
    )
    .bind(now)
    .bind(REPORTS_PER_TICK)
    .fetch_all(sender.pool())
    .await?;
    let mut sent = 0;
    for row in rows {
        if deadline.is_some_and(JobDeadline::has_passed) {
            break;
        }
        let report = DueReport {
            id: row.try_get("_id")?,
            next_send_at: row.try_get("nextSendAt")?,
            recurring_interval: row.try_get("recurringInterval")?,
            send_first_report_at: row.try_get("sendFirstReportAt")?,
            timezone: row.try_get("timezone")?,
        };
        if report.recurring_interval.is_none() {
            continue;
        }
        match claim_and_send(sender, &report, now).await {
            Ok(true) => sent += 1,
            Ok(false) => {}
            Err(error) => {
                tracing::error!("Cloud cost report {} could not be sent: {error}", report.id);
            }
        }
    }
    Ok(sent)
}

/// Claims a due report by moving it to its next send, then sends it as it
/// stood when it fell due and keeps what the send did (`claimAndSend`):
/// whether this worker claimed it.
async fn claim_and_send(
    sender: &ReportSender,
    report: &DueReport,
    now: DateTime<Utc>,
) -> Result<bool, String> {
    let next = next_send_after_due(
        report.next_send_at,
        report.recurring_interval.as_ref(),
        report.send_first_report_at.map(date_value).as_ref(),
        report.timezone.clone().map(Value::String).as_ref(),
        now,
    )
    .ok_or_else(|| "The report's interval could not be read.".to_string())?;
    let claimed = sqlx::query(
        r#"UPDATE "CloudCostReport" SET "nextSendAt" = $2, "updatedAt" = $4
        WHERE "_id" = $1 AND "nextSendAt" = $3"#,
    )
    .bind(report.id)
    .bind(next)
    .bind(report.next_send_at)
    .bind(now)
    .execute(sender.pool())
    .await
    .map_err(|error| error.to_string())?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }
    let result = sender
        .send(&report.id.to_string(), report.next_send_at, None)
        .await?;
    record_result(sender, report.id, &result, now)
        .await
        .map_err(|error| error.to_string())?;
    Ok(true)
}

/// Keeps what a send did as the report's `lastSendResult`, and moves
/// `lastSentAt` when it reached someone (`recordResult`).
async fn record_result(
    sender: &ReportSender,
    id: Uuid,
    result: &SendResult,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let kept = serde_json::to_value(result).unwrap_or(Value::Null);
    let sent_at = result.is_delivered().then_some(now);
    sqlx::query(
        r#"UPDATE "CloudCostReport"
        SET "lastSendResult" = $2, "lastSentAt" = COALESCE($3, "lastSentAt"),
            "updatedAt" = $4, "version" = "version" + 1
        WHERE "_id" = $1"#,
    )
    .bind(id)
    .bind(kept)
    .bind(sent_at)
    .bind(now)
    .execute(sender.pool())
    .await?;
    Ok(())
}
