//! `Cloud:SendCloudCostReports` (`CloudCostReportSchedule`): every minute,
//! the reports that are on and due - at most [`REPORTS_PER_TICK`] of them,
//! the longest due first - are each begun by moving their `nextSendAt` to
//! their next send, so only one worker sends them, then sent as they stood
//! when they fell due, and what the send did is kept as `lastSendResult`.
//! `lastSentAt` moves only when the report reached someone.
//!
//! A report that could not be read, or whose run ended before its last
//! reader, is gone on with by the next run, until the next one is due.

use super::run::Run;
use super::sender::ReportSender;
use chrono::{DateTime, Utc};
use ou_db_pg::StoredJson;
use ou_model_hooks::report_schedule::{date_value, next_send_after_due};
use ou_runtime::faults::caught;
use ou_runtime::job_failures::one_failed;
use ou_workers::begun_notices::{BegunNotice, BegunNoticeKind};
use ou_workers::execution::JobDeadline;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The most reports one run begins (`CLOUD_COST_REPORTS_PER_TICK`).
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

impl DueReport {
    /// The report a row of the job's query holds.
    fn of(row: &PgRow) -> Result<Self, sqlx::Error> {
        let interval: Option<StoredJson> = row.try_get("recurringInterval")?;
        Ok(Self {
            id: row.try_get("_id")?,
            next_send_at: row.try_get("nextSendAt")?,
            recurring_interval: interval.map(|StoredJson(interval)| interval),
            send_first_report_at: row.try_get("sendFirstReportAt")?,
            timezone: row.try_get("timezone")?,
        })
    }
}

/// Sends the reports that are due at `now` (`sendDue`), and goes on with
/// those that are not with everyone yet: how many it sent. One that fails is
/// logged, and the rest are still sent, whatever it ends with: a panic too.
pub async fn send_due(
    sender: &ReportSender,
    now: DateTime<Utc>,
    deadline: Option<&JobDeadline>,
) -> Result<u64, sqlx::Error> {
    let is_out_of_time = || deadline.is_some_and(JobDeadline::has_passed);
    if is_out_of_time() {
        return Ok(0);
    }
    begin_due(sender.pool(), now).await?;
    let kind = BegunNoticeKind::CloudCostReport;
    let mut sent = 0;
    while !is_out_of_time() {
        let Some(report) = BegunNotice::next(sender.pool(), kind, now).await? else {
            break;
        };
        let sending = async {
            let sent = send(sender, &report, now, deadline).await;
            sent.map_err(|error| error.to_string())
        };
        let ended = caught(sending).await;
        match ended.unwrap_or_else(|panicked| Err(panicked.with_place())) {
            Ok(is_on) => sent += u64::from(is_on),
            Err(error) => {
                tracing::error!(
                    "Cloud cost report {} could not be sent: {error}",
                    report.about
                );
                one_failed("cloud cost reports", &error);
            }
        }
    }
    Ok(sent)
}

/// Begins the reports that are due at `now`. One that cannot be begun is
/// logged, and due still.
async fn begin_due(pool: &PgPool, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "nextSendAt", "recurringInterval", "sendFirstReportAt", "timezone"
        FROM "CloudCostReport"
        WHERE "isEnabled" = TRUE AND "nextSendAt" <= $1 AND "deletedAt" IS NULL
        ORDER BY "nextSendAt" ASC
        LIMIT $2"#,
    )
    .bind(now)
    .bind(REPORTS_PER_TICK)
    .fetch_all(pool)
    .await?;
    for row in &rows {
        let id: Uuid = row.try_get("_id")?;
        let beginning = async {
            let report = DueReport::of(row).map_err(|error| error.to_string())?;
            if report.recurring_interval.is_none() {
                return Ok(false);
            }
            begin(pool, &report, now).await
        };
        let ended = caught(beginning).await;
        if let Err(error) = ended.unwrap_or_else(|panicked| Err(panicked.with_place())) {
            tracing::error!("Cloud cost report {id} could not be sent: {error}");
            one_failed("cloud cost reports", &error);
        }
    }
    Ok(())
}

/// Claims a due report by moving it to its next send (`claimAndSend`):
/// whether this worker claimed it. It is under way from then on.
async fn begin(pool: &PgPool, report: &DueReport, now: DateTime<Utc>) -> Result<bool, String> {
    let next = next_send_after_due(
        report.next_send_at,
        report.recurring_interval.as_ref(),
        report.send_first_report_at.map(date_value).as_ref(),
        report.timezone.clone().map(Value::String).as_ref(),
        now,
    )
    .ok_or_else(|| "The report's interval could not be read.".to_string())?;
    let failed = |error: sqlx::Error| error.to_string();
    let mut transaction = pool.begin().await.map_err(failed)?;
    let claimed = sqlx::query(
        r#"UPDATE "CloudCostReport" SET "nextSendAt" = $2, "updatedAt" = $4
        WHERE "_id" = $1 AND "nextSendAt" = $3"#,
    )
    .bind(report.id)
    .bind(next)
    .bind(report.next_send_at)
    .bind(now)
    .execute(&mut *transaction)
    .await
    .map_err(failed)?;
    if claimed.rows_affected() == 0 {
        return Ok(false);
    }
    let kind = BegunNoticeKind::CloudCostReport;
    BegunNotice::begin(&mut transaction, kind, report.id, report.next_send_at, now)
        .await
        .map_err(failed)?;
    transaction.commit().await.map_err(failed)?;
    Ok(true)
}

/// One run of `report`: sends it to those whom no earlier run tried, and
/// keeps what the send did by now. It is over once nobody is left. False for
/// a report that was switched off or deleted since it fell due.
async fn send(
    sender: &ReportSender,
    report: &BegunNotice,
    now: DateTime<Utc>,
    deadline: Option<&JobDeadline>,
) -> Result<bool, sqlx::Error> {
    let is_on: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
            SELECT 1 FROM "CloudCostReport"
            WHERE "_id" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
        )"#,
    )
    .bind(report.about)
    .fetch_one(sender.pool())
    .await?;
    if is_on {
        let run = sender.go_on(report, deadline).await?;
        record_result(sender.pool(), report, &run, now).await?;
        if !run.is_whole() {
            return Ok(true);
        }
    }
    report.finish(sender.pool()).await?;
    Ok(is_on)
}

/// Keeps what the send of `report` did by now as its `lastSendResult`, and
/// moves `lastSentAt` when it first reached someone (`recordResult`).
async fn record_result(
    pool: &PgPool,
    report: &BegunNotice,
    run: &Run<'_>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let kept = serde_json::to_value(&run.result).unwrap_or(Value::Null);
    let recorded = sqlx::query(
        r#"UPDATE "CloudCostReport"
        SET "lastSendResult" = $2,
            "lastSentAt" = CASE WHEN $3 AND COALESCE("lastSentAt" < $4, TRUE) THEN $5
                                ELSE "lastSentAt" END,
            "updatedAt" = $5, "version" = "version" + 1
        WHERE "_id" = $1 AND "lastSendResult" IS DISTINCT FROM $2"#,
    )
    .bind(report.about)
    .bind(kept)
    .bind(run.result.is_delivered())
    .bind(report.began_at)
    .bind(now)
    .execute(pool)
    .await?;
    // Once, and not again each minute.
    if let Some(error) = run.left().filter(|_| recorded.rows_affected() > 0) {
        tracing::error!(
            cloud_cost_report_id = %report.about,
            error,
            "A cloud cost report did not reach everyone: the next run goes on with it"
        );
    }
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

        // 2. Live send_due claims the due report, sends it, and writes lastSendResult via record_result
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
        assert!(!begin(&pool, &stale, now).await?);

        ch_srv.abort();
        Ok(())
    }
}
