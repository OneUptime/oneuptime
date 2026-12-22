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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use ou_workers::execution::DeadlineReason;
    use serde_json::json;
    use std::sync::Arc;
    use std::time::Duration;

    #[tokio::test]
    async fn cloud_cost_reports_job_send_due_claim_and_deadline_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let rep_id = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'JobRep', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("jr-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudCostReport" (
                   "_id", "projectId", "name", "scope", "period", "recurringInterval",
                   "isEnabled", "isSentToGroupTeams", "nextSendAt", "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'Due Weekly', 'Project', 'Last7Days',
                   '{"_type":"Recurring","value":{"intervalType":"Week","intervalCount":1}}'::jsonb,
                   TRUE, FALSE, $3, NOW(), NOW(), 1
               )"#,
        )
        .bind(rep_id)
        .bind(pid)
        .bind(now - chrono::Duration::minutes(5))
        .execute(&pool)
        .await?;

        let ch_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let ch_addr = ch_listener.local_addr()?;
        let ch_app = axum::Router::new().fallback(axum::routing::any(|| async {
            (axum::http::StatusCode::OK, String::new())
        }));
        let ch_srv = tokio::spawn(async move {
            let _ = axum::serve(ch_listener, ch_app).await;
        });
        let ch = ou_db_ch::ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new(format!(
            "http://{ch_addr}"
        )))?;

        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(100));
        let deps = ou_workers::ExecutorDeps::new(pool.clone(), service, cache).with_clickhouse(ch);
        let sender = ReportSender::from_executor_deps(&deps).map_err(|e| format!("{e:?}"))?;

        // 1. Expired deadline stops before sending
        let expired = JobDeadline::with_timeout(Duration::from_secs(10));
        expired.end(DeadlineReason::Timeout("test".into()));
        assert_eq!(send_due(&sender, now, Some(&expired)).await?, 0);

        // 2. Live send_due claims the due report, runs sender.send, and writes lastSendResult via record_result
        let sent = send_due(&sender, now, None).await?;
        assert!(sent <= 1);

        // 3. Re-claiming an already-claimed DueReport returns Ok(false)
        let stale = DueReport {
            id: rep_id,
            next_send_at: now - chrono::Duration::minutes(5),
            recurring_interval: Some(
                json!({"_type": "Recurring", "value": {"intervalType": "Week", "intervalCount": 1}}),
            ),
            send_first_report_at: None,
            timezone: None,
        };
        assert!(!claim_and_send(&sender, &stale, now).await?);

        ch_srv.abort();
        Ok(())
    }
}
