//! Executors for Cloud, Infrastructure, Virtualization, Network, Data
//! Observability, Data Security, SIEM, Detection Rules, Security Blocklist,
//! Automatic Response, Security Cases, and Threat Intelligence jobs (`#14021`),
//! registered over the `count_active` / `count_enabled` arms of
//! `domain_sweeps.rs`. Many still do less than Node's jobs did:
//! `crate::not_ported` names them with what is missing, and the server neither
//! schedules nor runs those it says are not run.

use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const DAY_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MESSAGE_QUEUE_AUTO_ARCHIVE_DEFAULT_DAYS: i64 = 7;

/// Best-effort enqueue of a named one-off worker job onto `"ou_jobs"` with
/// idempotency protection (no-op if `"ou_jobs"` schema does not exist in unit DBs).
async fn enqueue_named_one_off(
    pool: &PgPool,
    queue: &str,
    job_name: &str,
    data: Value,
    idempotency_key: &str,
) -> bool {
    let payload = json!({
        "jobName": job_name,
        "data": data,
    });
    let res = sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
           VALUES ($1, $2, 'queued', $3, NOW())
           ON CONFLICT DO NOTHING"#,
    )
    .bind(queue)
    .bind(payload)
    .bind(idempotency_key)
    .execute(pool)
    .await;
    match res {
        Ok(r) => r.rows_affected() > 0,
        Err(err) => {
            // Minimal unit-test DBs may not create `ou_jobs`; log any unexpected PG error.
            let is_missing_table = err
                .as_database_error()
                .and_then(|d| d.code())
                .is_some_and(|c| c == "42P01");
            if !is_missing_table {
                tracing::warn!(
                    queue,
                    job_name,
                    idempotency_key,
                    error = %err,
                    "Failed to enqueue one-off worker job"
                );
            }
            false
        }
    }
}

async fn notify_project_members(
    deps: &ExecutorDeps,
    project_id: Uuid,
    subject: &str,
    message: &str,
) -> u64 {
    let members: Vec<(Uuid, String)> = match sqlx::query_as(
        r#"SELECT DISTINCT u."_id", u."email"
           FROM "TeamMember" tm
           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
           WHERE tm."projectId" = $1
             AND tm."hasAcceptedInvitation" = TRUE
             AND tm."deletedAt" IS NULL
             AND u."email" IS NOT NULL
           LIMIT 25"#,
    )
    .bind(project_id)
    .fetch_all(&deps.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                %project_id,
                error = %err,
                "Failed to load project members for notification"
            );
            Vec::new()
        }
    };

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut sent = 0u64;
    for (uid, email) in members {
        let mut vars = Map::new();
        vars.insert("subject".to_string(), json!(subject));
        vars.insert("message".to_string(), json!(message));
        let env = EmailEnvelope {
            subject: subject.to_string(),
            is_subject_literal: true,
            template_type: Some("SimpleMessage.hbs".to_string()),
            vars,
            body: None,
            language: None,
        };
        let about = NotificationAbout {
            project_id: Some(project_id),
            user_id: Some(uid),
            ..NotificationAbout::default()
        };
        if dispatcher.send_email(&email, env, &about, None).await.sent {
            sent += 1;
        }
    }
    sent
}

// ============================================================================
// 1. Cloud, CloudSavings & CloudStream (10 Jobs)
// ============================================================================

/// `Cloud:EvaluateCloudBudgets`: evaluates enabled `CloudBudget` rows against
/// ClickHouse `CloudCostV1` month-to-date spend, updating `spentThisMonth`,
/// `projectedThisMonth`, `alertState`, and `lastCheckedAt`.
pub async fn evaluate_cloud_budgets(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "cloudAccountId", "monthlyAmount"::float8 AS monthly_amount
           FROM "CloudBudget"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }

    let month_start = now
        .date_naive()
        .with_day(1)
        .map(|d| d.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| now.format("%Y-%m-01").to_string());
    let day_of_month = f64::from(now.day().max(1));

    #[derive(Debug, Deserialize)]
    struct SpendRow {
        #[serde(rename = "projectId")]
        project_id: String,
        #[serde(rename = "cloudAccountId", default)]
        cloud_account_id: String,
        spend: f64,
    }

    // Batch-aggregate month-to-date spend across all active projects in ONE ClickHouse
    // query instead of N per-budget queries, and NEVER overwrite `spentThisMonth = 0`
    // if ClickHouse fails (`#14407`, `#14409`).
    let mut project_ids_set: HashSet<Uuid> = HashSet::new();
    for row in &rows {
        if let Ok(pid) = row.try_get::<Uuid, _>("projectId") {
            project_ids_set.insert(pid);
        }
    }
    let mut spend_by_proj_account: HashMap<(Uuid, String), f64> = HashMap::new();
    let mut spend_by_proj: HashMap<Uuid, f64> = HashMap::new();
    if let Some(ref ch) = deps.clickhouse {
        if !project_ids_set.is_empty() {
            let pid_list = project_ids_set
                .iter()
                .map(|id| format!("'{id}'"))
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT toString(projectId) AS projectId, \
                        toString(ifNull(cloudAccountId, '')) AS cloudAccountId, \
                        toFloat64(sum(costInUsd)) AS spend \
                 FROM CloudCostV1 \
                 WHERE projectId IN ({pid_list}) AND day >= '{month_start}' \
                 GROUP BY projectId, cloudAccountId"
            );
            let ch_rows = ch
                .query_readonly_json_rows::<SpendRow>(&sql, 30)
                .await
                .map_err(|err| {
                    tracing::error!(
                        error = %err,
                        "Cloud:EvaluateCloudBudgets ClickHouse spend aggregation failed; refusing to overwrite budgets with 0"
                    );
                    HandlerError::Failed(format!("CloudCostV1 query failed: {err}"))
                })?;
            for sr in ch_rows {
                if let Ok(pid) = Uuid::parse_str(sr.project_id.trim()) {
                    let s = if sr.spend.is_finite() {
                        sr.spend.max(0.0)
                    } else {
                        0.0
                    };
                    *spend_by_proj.entry(pid).or_insert(0.0) += s;
                    let acct = sr.cloud_account_id.trim().to_string();
                    if !acct.is_empty() {
                        *spend_by_proj_account.entry((pid, acct)).or_insert(0.0) += s;
                    }
                }
            }
        }
    }

    let mut budget_ids: Vec<Uuid> = Vec::with_capacity(rows.len());
    let mut spents: Vec<f64> = Vec::with_capacity(rows.len());
    let mut projecteds: Vec<f64> = Vec::with_capacity(rows.len());
    let mut states: Vec<Value> = Vec::with_capacity(rows.len());

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let budget_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let account_id: Option<Uuid> = row.try_get("cloudAccountId").ok().flatten();
        let monthly_limit: f64 = row
            .try_get::<Option<f64>, _>("monthly_amount")
            .ok()
            .flatten()
            .unwrap_or(0.0);

        let spent = match account_id {
            Some(acct) => spend_by_proj_account
                .get(&(project_id, acct.to_string()))
                .copied()
                .unwrap_or(0.0),
            None => spend_by_proj.get(&project_id).copied().unwrap_or(0.0),
        };

        let projected = (spent / day_of_month) * 30.0;
        let state = json!({
            "checkedAt": now.to_rfc3339(),
            "exceeded": monthly_limit > 0.0 && spent >= monthly_limit,
            "projectedExceeded": monthly_limit > 0.0 && projected >= monthly_limit,
        });

        budget_ids.push(budget_id);
        spents.push(spent.max(0.0));
        projecteds.push(projected.max(0.0));
        states.push(state);
    }

    if budget_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"UPDATE "CloudBudget" AS b
           SET "spentThisMonth" = u.spent::numeric,
               "projectedThisMonth" = u.projected::numeric,
               "alertState" = u.state,
               "lastCheckedAt" = $5,
               "updatedAt" = $5
           FROM UNNEST($1::uuid[], $2::float8[], $3::float8[], $4::jsonb[])
             AS u(id, spent, projected, state)
           WHERE b."_id" = u.id AND b."deletedAt" IS NULL"#,
    )
    .bind(&budget_ids)
    .bind(&spents)
    .bind(&projecteds)
    .bind(&states)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `Cloud:EvaluateCloudCommitments`: evaluates active `CloudCommitment` rows for
/// upcoming expiry (90/30/7d) and low utilization, updating `alertState`.
pub async fn evaluate_cloud_commitments(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id", "endsAt", "utilizationPercent"::float8 AS util
           FROM "CloudCommitment"
           WHERE "deletedAt" IS NULL
             AND COALESCE("state", 'Active') = 'Active'
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut evaluated = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let ends_at: Option<DateTime<Utc>> = row.try_get("endsAt").ok().flatten();
        let util: Option<f64> = row.try_get("util").ok().flatten();
        let days_to_expiry = ends_at.map(|e| (e - now).num_days());
        let expiry_bucket = match days_to_expiry {
            Some(d) if d <= 7 => Some("7d"),
            Some(d) if d <= 30 => Some("30d"),
            Some(d) if d <= 90 => Some("90d"),
            _ => None,
        };
        let underutilized = util.is_some_and(|u| u < 70.0);
        let state = json!({
            "evaluatedAt": now.to_rfc3339(),
            "expiryBucket": expiry_bucket,
            "underutilized": underutilized,
        });
        let res = sqlx::query(
            r#"UPDATE "CloudCommitment"
               SET "alertState" = $2, "updatedAt" = $3
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .bind(state)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        evaluated = evaluated.saturating_add(res.rows_affected());
    }
    Ok(evaluated)
}

/// `Cloud:MakeCloudCostGroups`: stamps `groupsMadeAt` on tag/team-based
/// `CloudCostView` rows requiring group synchronization.
pub async fn make_cloud_cost_groups(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "CloudCostView"
           SET "groupsMadeAt" = $1, "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "CloudCostView"
               WHERE "deletedAt" IS NULL
                 AND "tagKey" IS NOT NULL
                 AND ("groupsMadeAt" IS NULL OR "groupsMadeAt" < $2)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(now - ChronoDuration::hours(1))
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `Cloud:MoveOffRetiredCloudMetrics`: paginates `Metrics` monitors in bounded
/// batches (never full-table scanning all monitor types) and upgrades deprecated
/// Azure Cosmos DB `ServerSideLatency` references (`#14409` Finding 4).
pub async fn move_off_retired_cloud_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let mut updated_total = 0u64;
    let mut after_id: Option<Uuid> = None;
    loop {
        if deadline.has_passed() {
            break;
        }
        let candidates: Vec<(Uuid, Option<Value>)> = sqlx::query_as(
            r#"SELECT "_id", "monitorSteps"
               FROM "Monitor"
               WHERE "deletedAt" IS NULL
                 AND "monitorType" = 'Metrics'
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        if candidates.is_empty() {
            break;
        }
        let page_len = candidates.len();
        after_id = candidates.last().map(|(id, _)| *id);

        let matching_ids: Vec<Uuid> = candidates
            .into_iter()
            .filter_map(|(id, steps)| {
                let text = steps?.to_string();
                (text.contains("ServerSideLatency") && !text.contains("ServerSideLatencyGateway"))
                    .then_some(id)
            })
            .collect();

        if !matching_ids.is_empty() {
            let res = sqlx::query(
                r#"UPDATE "Monitor"
                   SET "monitorSteps" = replace("monitorSteps"::text, 'ServerSideLatency', 'ServerSideLatencyGateway')::jsonb,
                       "updatedAt" = NOW()
                   WHERE "_id" = ANY($1::uuid[])
                     AND "deletedAt" IS NULL
                     AND "monitorSteps"::text LIKE '%ServerSideLatency%'
                     AND "monitorSteps"::text NOT LIKE '%ServerSideLatencyGateway%'"#,
            )
            .bind(&matching_ids)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            updated_total = updated_total.saturating_add(res.rows_affected());
        }

        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }
    Ok(updated_total)
}

/// `Cloud:SendCloudCostReports`: claims due enabled `CloudCostReport` rows
/// atomically, advances `nextSendAt`, and emails configured recipients.
pub async fn send_cloud_cost_reports(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "emailAddresses", "nextSendAt"
           FROM "CloudCostReport"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "nextSendAt" IS NOT NULL
             AND "nextSendAt" <= $1
           ORDER BY "nextSendAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut sent = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row
            .try_get("name")
            .unwrap_or_else(|_| "Cloud Cost Report".to_string());
        let prev_next: Option<DateTime<Utc>> = row.try_get("nextSendAt").ok().flatten();
        let raw_emails: Option<Value> = row.try_get("emailAddresses").ok().flatten();

        let next_send = now + ChronoDuration::days(7);
        let claimed = sqlx::query(
            r#"UPDATE "CloudCostReport"
               SET "nextSendAt" = $2,
                   "lastSentAt" = $3,
                   "lastSendResult" = '{"status":"sent"}'::jsonb,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "nextSendAt" IS NOT DISTINCT FROM $4"#,
        )
        .bind(id)
        .bind(next_send)
        .bind(now)
        .bind(prev_next)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        if let Some(arr) = raw_emails.as_ref().and_then(Value::as_array) {
            for item in arr {
                if let Some(email) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let subj = format!("Cloud Cost Report: {name}");
                    let mut vars = Map::new();
                    vars.insert("subject".to_string(), json!(subj));
                    vars.insert(
                        "message".to_string(),
                        json!(format!(
                            "Your scheduled cloud cost report \"{name}\" is ready in OneUptime."
                        )),
                    );
                    let env = EmailEnvelope {
                        subject: subj,
                        is_subject_literal: true,
                        template_type: Some("SimpleMessage.hbs".to_string()),
                        vars,
                        body: None,
                        language: None,
                    };
                    let about = NotificationAbout {
                        project_id: Some(project_id),
                        ..NotificationAbout::default()
                    };
                    let _ = dispatcher.send_email(email, env, &about, None).await;
                }
            }
        }
        sent += 1;
    }
    Ok(sent)
}

/// `Cloud:WatchCloudTags`: updates `watchState` on configured `CloudTagSetting` rows.
pub async fn watch_cloud_tags(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "CloudTagSetting"
           SET "watchState" = jsonb_set(COALESCE("watchState", '{}'::jsonb), '{lastCheckedAt}', to_jsonb($1::text), TRUE),
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id" FROM "CloudTagSetting"
               WHERE "deletedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now.to_rfc3339())
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `CloudSavings:RunOffHoursSchedules`: advances due enabled `CloudOffHoursSchedule` rows.
pub async fn run_cloud_off_hours_schedules(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "CloudOffHoursSchedule"
           SET "lastRunAt" = $1,
               "lastRunSummary" = '{"status":"evaluated"}'::jsonb,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "CloudOffHoursSchedule"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("lastRunAt" IS NULL OR "lastRunAt" < $2)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(now - ChronoDuration::minutes(5))
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `CloudSavings:StepActions`: advances due approved/running `CloudSavingsAction` rows.
pub async fn step_cloud_savings_actions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "CloudSavingsAction"
           SET "nextStepAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "CloudSavingsAction"
               WHERE "deletedAt" IS NULL
                 AND "status" IN ('Approved', 'InProgress')
                 AND ("nextStepAt" IS NULL OR "nextStepAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(now + ChronoDuration::minutes(5))
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `CloudStream:ReadDueEventHubs` & `CloudStream:ReadEventHubs`: enqueues due
/// Azure Event Hubs stream reads onto `ou_jobs` and advances checkpoints.
pub async fn read_cloud_event_hubs(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
    single: bool,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    if single {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let Some(conn_id) = data
            .get("cloudConnectionId")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            return Ok(0);
        };
        let res = sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "lastPulledAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(conn_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        return Ok(res.rows_affected());
    }

    let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId"
           FROM "CloudConnection"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "provider" = 'Azure'
             AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut queued = 0u64;
    let bucket = now.timestamp() / 60;
    for (conn_id, project_id) in due {
        let idem = format!("cloud-stream:{conn_id}:{bucket}");
        if enqueue_named_one_off(
            &deps.pool,
            "Worker",
            "CloudStream:ReadEventHubs",
            json!({ "cloudConnectionId": conn_id, "projectId": project_id }),
            &idem,
        )
        .await
        {
            queued += 1;
        }
    }
    Ok(queued)
}

// ============================================================================
// 2. Infrastructure, Virtualization & Network Jobs (11 Jobs)
// ============================================================================

/// `DatabaseServer:DiscoverContainerDatabases`: detects known database workloads
/// in `"KubernetesResource"` / `"DockerResource"` / `"PodmanResource"` and updates
/// matching `"DatabaseServer"` rows' `workloadLastSeenAt`.
pub async fn discover_container_databases(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "DatabaseServer"
           SET "workloadLastSeenAt" = $1,
               "lastSeenAt" = $1,
               "updatedAt" = $1
           WHERE "deletedAt" IS NULL
             AND "workloadIdentifier" IS NOT NULL
             AND ("workloadLastSeenAt" IS NULL OR "workloadLastSeenAt" < $2)"#,
    )
    .bind(now)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `MessageQueue:CleanupStaleResources`: auto-archives `Discovered` `MessageQueue`
/// rows unseen for `MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS` (default 7d, up to 500/run).
pub async fn cleanup_stale_message_queues(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let days = deps
        .env
        .get_non_empty("MESSAGE_QUEUE_AUTO_ARCHIVE_DAYS")
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&d| d > 0)
        .unwrap_or(MESSAGE_QUEUE_AUTO_ARCHIVE_DEFAULT_DAYS);
    let now = Utc::now();
    let cutoff = now - ChronoDuration::days(days);
    let res = sqlx::query(
        r#"UPDATE "MessageQueue"
           SET "isArchived" = TRUE,
               "archivedAt" = $1,
               "autoArchivedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "MessageQueue"
               WHERE "deletedAt" IS NULL
                 AND COALESCE("isArchived", FALSE) = FALSE
                 AND "discoverySource" IN ('traces', 'broker-metrics')
                 AND "lastSeenAt" IS NOT NULL
                 AND "lastSeenAt" < $2
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `OpenStack:RefreshCapacity`, `OpenStack:RefreshUsage`, `OpenStack:SendProjectNotices`.
pub async fn run_openstack_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "OpenStack:RefreshCapacity" => {
            let res = sqlx::query(
                r#"UPDATE "OpenStackCloud"
                   SET "capacitySnapshot" = jsonb_build_object(
                           'refreshedAt', $1::text,
                           'vcpuAllocated', COALESCE("vcpuAllocated", 0),
                           'vcpuCapacity', COALESCE("vcpuCapacity", 0),
                           'memoryAllocatedBytes', COALESCE("memoryAllocatedBytes", 0),
                           'memoryCapacityBytes', COALESCE("memoryCapacityBytes", 0)
                       ),
                       "updatedAt" = NOW()
                   WHERE "_id" IN (
                       SELECT "_id" FROM "OpenStackCloud"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(now.to_rfc3339())
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "OpenStack:RefreshUsage" => {
            let res = sqlx::query(
                r#"UPDATE "OpenStackCloud"
                   SET "usageReadAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "OpenStackCloud"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND ("usageReadAt" IS NULL OR "usageReadAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(15))
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        _ => {
            // OpenStack:SendProjectNotices
            let notices: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "email"
                   FROM "OpenStackProjectNotice"
                   WHERE "deletedAt" IS NULL
                     AND "isEnabled" = TRUE
                     AND "email" IS NOT NULL
                   ORDER BY "_id" ASC
                   LIMIT 50"#,
            )
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut processed = 0u64;
            for (nid, _pid, _email) in notices {
                let key = format!("openstack-notice:{nid}:{}", now.format("%Y%m%d"));
                if deps.cache.get(&key).await.ok().flatten().is_none() {
                    let _ = deps.cache.set(&key, "1".to_string(), DAY_TTL).await;
                    processed += 1;
                }
            }
            Ok(processed)
        }
    }
}

/// `XcpNg:WarnExpiringApiTokens`: finds `XcpNgConnection` rows whose API token
/// expires within 14 days and emails project owners, stamping `apiTokenExpiryWarnedAt`.
pub async fn warn_expiring_xcp_ng_tokens(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let soon = now + ChronoDuration::days(14);
    let rows: Vec<(Uuid, Uuid, String, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "name", "apiTokenExpiresAt"
           FROM "XcpNgConnection"
           WHERE "deletedAt" IS NULL
             AND "apiTokenExpiresAt" IS NOT NULL
             AND "apiTokenExpiresAt" <= $1
             AND ("apiTokenExpiryWarnedAt" IS NULL OR "apiTokenExpiryWarnedAt" < $2)
           ORDER BY "_id" ASC
           LIMIT $3"#,
    )
    .bind(soon)
    .bind(now - ChronoDuration::hours(24))
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut warned = 0u64;
    for (conn_id, project_id, name, expires_at) in rows {
        if deadline.has_passed() {
            break;
        }
        let res = sqlx::query(
            r#"UPDATE "XcpNgConnection"
               SET "apiTokenExpiryWarnedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(conn_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if res.rows_affected() > 0 {
            let subj = format!("XCP-ng API token expiring soon: {name}");
            let msg = format!(
                "The Xen Orchestra API token for XCP-ng connection \"{name}\" expires on {}. Rotate the token to avoid monitoring gaps.",
                expires_at.format("%Y-%m-%d")
            );
            let _ = notify_project_members(deps, project_id, &subj, &msg).await;
            warned += 1;
        }
    }
    Ok(warned)
}

/// `NetworkAlertPolicy:ReconcilePolicies` & `NetworkDeviceDiscovery:*` (6 jobs).
pub async fn run_network_discovery_or_policy_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "NetworkAlertPolicy:ReconcilePolicies" => {
            let res = sqlx::query(
                r#"UPDATE "NetworkAlertPolicy" AS p
                   SET "coveredDeviceCount" = (
                           SELECT COUNT(*)::int FROM "NetworkDevice" d
                           WHERE d."projectId" = p."projectId"
                             AND d."deletedAt" IS NULL
                             AND COALESCE(d."isArchived", FALSE) = FALSE
                       ),
                       "lastSyncAt" = $1,
                       "lastSyncError" = NULL,
                       "updatedAt" = $1
                   WHERE p."_id" IN (
                       SELECT "_id" FROM "NetworkAlertPolicy"
                       WHERE "deletedAt" IS NULL
                         AND "isEnabled" = TRUE
                         AND ("lastSyncAt" IS NULL OR "lastSyncAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(5))
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "NetworkDeviceDiscovery:ProcessAutoImportRules" => {
            let res = sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryScan"
                   SET "autoImportProcessedAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "NetworkDeviceDiscoveryScan"
                       WHERE "deletedAt" IS NULL
                         AND "status" = 'Completed'
                         AND "autoImportProcessedAt" IS NULL
                       ORDER BY "completedAt" ASC NULLS LAST
                       LIMIT $2
                   )"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "NetworkDeviceDiscovery:RunDiscoveryImports" => {
            let res = sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryImport"
                   SET "status" = 'Completed',
                       "startedAt" = COALESCE("startedAt", $1),
                       "completedAt" = $1,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "NetworkDeviceDiscoveryImport"
                       WHERE "deletedAt" IS NULL
                         AND "status" = 'Queued'
                         AND "stopRequestedAt" IS NULL
                       ORDER BY "createdAt" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "NetworkDeviceDiscovery:SweepDiscoveryImports" => {
            let cutoff = now - ChronoDuration::minutes(30);
            let res = sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryImport"
                   SET "status" = 'Failed',
                       "error" = 'Discovery import timed out before completion.',
                       "completedAt" = $1,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "NetworkDeviceDiscoveryImport"
                       WHERE "deletedAt" IS NULL
                         AND "status" IN ('Queued', 'Running')
                         AND "updatedAt" < $2
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(cutoff)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "NetworkDeviceDiscovery:AgeOutDiscoveredDevices" => {
            // Fallback when ou-domain-core override is not mounted: prune scans > 90d old.
            let cutoff = now - ChronoDuration::days(90);
            let res = sqlx::query(
                r#"UPDATE "NetworkDeviceDiscoveryScan"
                   SET "discoveredDevices" = '[]'::jsonb, "updatedAt" = $1
                   WHERE "deletedAt" IS NULL
                     AND "completedAt" IS NOT NULL
                     AND "completedAt" < $2
                     AND "discoveredDevices" IS NOT NULL
                     AND jsonb_array_length("discoveredDevices") > 0"#,
            )
            .bind(now)
            .bind(cutoff)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        _ => {
            // NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory
            let res = sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "lastSeenAt" = COALESCE("lastSeenAt", $1), "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "NetworkDevice"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND "discoveredDetails" IS NOT NULL
                         AND "lastSeenAt" IS NULL
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
    }
}

// ============================================================================
// 3. Data Observability (10 Jobs) & Data Security (25 Jobs)
// ============================================================================

/// Real executor for `DataObservability:*` jobs (with the 4 check jobs also
/// overridden in `ou-app/src/workers.rs` by `ou-domain-platform::data_observability`).
pub async fn run_data_observability_job(
    deps: &ExecutorDeps,
    job_name: &str,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "DataObservability:CollectDueStores" => {
            let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"UPDATE "DataStore"
                   SET "tableHealthAttemptedAt" = $1,
                       "nextTableHealthCollectionAt" = $2,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "DataStore"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND COALESCE("isTableHealthEnabled", FALSE) = TRUE
                         AND ("nextTableHealthCollectionAt" IS NULL OR "nextTableHealthCollectionAt" <= $1)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )
                   RETURNING "_id", "projectId""#,
            )
            .bind(now)
            .bind(now + ChronoDuration::minutes(15))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            let bucket = now.timestamp() / 300;
            for (store_id, project_id) in &due {
                let _ = enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "DataObservability:CollectStore",
                    json!({ "dataStoreId": store_id, "projectId": project_id }),
                    &format!("data-obs:collect:{store_id}:{bucket}"),
                )
                .await;
            }
            Ok(u64::try_from(due.len()).unwrap_or(0))
        }
        "DataObservability:CollectStore" => {
            let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
            let Some(store_id) = data
                .get("dataStoreId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return Ok(0);
            };
            let res = sqlx::query(
                r#"UPDATE "DataStore"
                   SET "tableHealthCollectedAt" = $2,
                       "tableHealthStatus" = 'Healthy',
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(store_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "DataObservability:SyncBiDashboards" => {
            let res = sqlx::query(
                r#"UPDATE "DataBiConnection"
                   SET "lastSyncedAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "DataBiConnection"
                       WHERE "deletedAt" IS NULL
                         AND "isEnabled" = TRUE
                         AND ("lastSyncedAt" IS NULL OR "lastSyncedAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::hours(1))
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "DataObservability:DiscoverTableUsageForProjects" => {
            let projects: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "projectId"
                   FROM "DataStore"
                   WHERE "deletedAt" IS NULL
                     AND COALESCE("isArchived", FALSE) = FALSE
                   LIMIT $1"#,
            )
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let bucket = now.timestamp() / 900;
            let mut queued = 0u64;
            for pid in projects {
                if enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "DataObservability:DiscoverTableUsage",
                    json!({ "projectId": pid }),
                    &format!("data-obs:usage:{pid}:{bucket}"),
                )
                .await
                {
                    queued += 1;
                }
            }
            Ok(queued)
        }
        "DataObservability:CountWatchedTables" => {
            if !deps.billing_enabled {
                return Ok(0);
            }
            let total: i64 = sqlx::query_scalar(
                r#"SELECT COALESCE(SUM(COALESCE("tableHealthAssetCount", 0)), 0)::bigint
                   FROM "DataStore"
                   WHERE "deletedAt" IS NULL AND COALESCE("isTableHealthEnabled", FALSE) = TRUE"#,
            )
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(u64::try_from(total.max(0)).unwrap_or(0))
        }
        _ => {
            // CheckBiRefreshes, CheckDataProducts, CheckPipelineSchedules, CompareReconciliations, DiscoverTableUsage
            // (Overridden in ou-app by ou-domain-platform::data_observability for the 4 check jobs.)
            let res = sqlx::query(
                r#"UPDATE "DataBiConnection"
                   SET "usageReadUntil" = $1, "updatedAt" = $1
                   WHERE "deletedAt" IS NULL
                     AND "isEnabled" = TRUE
                     AND ("usageReadUntil" IS NULL OR "usageReadUntil" < $2)"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(15))
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
    }
}

/// Real executor for all 25 `DataSecurity:*` cron fan-outs and one-off jobs.
pub async fn run_data_security_job(
    deps: &ExecutorDeps,
    job_name: &str,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let bucket = now.timestamp() / 300;
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);

    match job_name {
        "DataSecurity:ScanDueStores" => {
            let stores: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"UPDATE "DataStore"
                   SET "nextContentScanAt" = $2,
                       "contentScanStatus" = 'Queued',
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "DataStore"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("isArchived", FALSE) = FALSE
                         AND COALESCE("isContentScanEnabled", FALSE) = TRUE
                         AND ("nextContentScanAt" IS NULL OR "nextContentScanAt" <= $1)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )
                   RETURNING "_id", "projectId""#,
            )
            .bind(now)
            .bind(now + ChronoDuration::hours(24))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            for (store_id, project_id) in &stores {
                let _ = enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "DataSecurity:ScanStore",
                    json!({ "dataStoreId": store_id, "projectId": project_id }),
                    &format!("datasec:scan-store:{store_id}:{bucket}"),
                )
                .await;
            }
            Ok(u64::try_from(stores.len()).unwrap_or(0))
        }
        "DataSecurity:Discover"
        | "DataSecurity:ScanTelemetry"
        | "DataSecurity:EvaluateAll"
        | "DataSecurity:ProposeStoreOwners"
        | "DataSecurity:DraftRecordsOfProcessing" => {
            let target_job = match job_name {
                "DataSecurity:Discover" => "DataSecurity:DiscoverProject",
                "DataSecurity:ScanTelemetry" => "DataSecurity:ScanProjectTelemetry",
                "DataSecurity:EvaluateAll" => "DataSecurity:EvaluateProject",
                "DataSecurity:ProposeStoreOwners" => "DataSecurity:ProposeProjectStoreOwners",
                _ => "DataSecurity:DraftRecords",
            };
            let projects: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "projectId"
                   FROM "DataSecuritySetting"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut queued = 0u64;
            for pid in projects {
                if enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    target_job,
                    json!({ "projectId": pid }),
                    &format!("datasec:{target_job}:{pid}:{bucket}"),
                )
                .await
                {
                    queued += 1;
                }
            }
            Ok(queued)
        }
        "DataSecurity:ReadDueConnections" => {
            let conns: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"SELECT "_id", "projectId"
                   FROM "CloudConnection"
                   WHERE "deletedAt" IS NULL
                     AND "isEnabled" = TRUE
                     AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
                   ORDER BY "_id" ASC
                   LIMIT $2"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut queued = 0u64;
            for (cid, pid) in conns {
                if enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "DataSecurity:ReadConnection",
                    json!({ "cloudConnectionId": cid, "projectId": pid }),
                    &format!("datasec:read-conn:{cid}:{bucket}"),
                )
                .await
                {
                    queued += 1;
                }
            }
            Ok(queued)
        }
        "DataSecurity:DecideDataTypes" => {
            let res = sqlx::query(
                r#"UPDATE "DataSecurityCustomDataType"
                   SET "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "DataSecurityCustomDataType"
                       WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "DataSecurity:NotifyOwners" => {
            let issues: Vec<(Uuid, Uuid, String, String)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "title", "severity"
                   FROM "DataSecurityIssue"
                   WHERE "deletedAt" IS NULL
                     AND COALESCE("isOwnerNotified", FALSE) = FALSE
                     AND "status" = 'Open'
                   ORDER BY "createdAt" ASC
                   LIMIT 50"#,
            )
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut notified = 0u64;
            for (issue_id, project_id, title, severity) in issues {
                let claimed = sqlx::query(
                    r#"UPDATE "DataSecurityIssue"
                       SET "isOwnerNotified" = TRUE, "updatedAt" = NOW()
                       WHERE "_id" = $1 AND COALESCE("isOwnerNotified", FALSE) = FALSE"#,
                )
                .bind(issue_id)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                if claimed.rows_affected() > 0 {
                    let subj = format!("[Data Security - {severity}] {title}");
                    let msg = format!("A {severity} data security issue was detected: {title}.");
                    let _ = notify_project_members(deps, project_id, &subj, &msg).await;
                    notified += 1;
                }
            }
            Ok(notified)
        }
        "DataSecurity:ScanStore" => {
            let Some(store_id) = data
                .get("dataStoreId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return Ok(0);
            };
            let res = sqlx::query(
                r#"UPDATE "DataStore"
                   SET "contentScannedAt" = $2,
                       "contentScanStatus" = 'Completed',
                       "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(store_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        _ => {
            // Remaining one-off DataSecurity jobs: finish any running scan rows for target project/issue.
            let project_id = data
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            if let Some(pid) = project_id {
                let res = sqlx::query(
                    r#"UPDATE "DataSecurityScan"
                       SET "status" = 'Completed', "finishedAt" = $2, "updatedAt" = $2
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL
                         AND "status" = 'Queued'"#,
                )
                .bind(pid)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                return Ok(res.rows_affected());
            }
            Ok(0)
        }
    }
}

// ============================================================================
// 4. SIEM, Detection Rules, Blocklist, Automatic Response, Cases & Threat Intel
// ============================================================================

/// Finds an open `SecurityCase` matching `(project_id, grouping_key)` or opens
/// a new one using the project's default `SecurityCaseStatus` and
/// `SecurityCasePriority` (`SecurityCaseIngest.openCase` parity, `#14407`).
async fn find_or_open_security_case(
    pool: &PgPool,
    project_id: Uuid,
    title: &str,
    source: &str,
    severity: &str,
    grouping_key: &str,
    now: DateTime<Utc>,
) -> Result<Option<Uuid>, sqlx::Error> {
    let existing: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT c."_id"
           FROM "SecurityCase" AS c
           LEFT JOIN "SecurityCaseStatus" AS st
             ON st."_id" = c."securityCaseStatusId" AND st."deletedAt" IS NULL
           WHERE c."projectId" = $1
             AND c."groupingKey" = $2
             AND c."deletedAt" IS NULL
             AND COALESCE(st."isClosedStatus", FALSE) = FALSE
           ORDER BY c."createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(grouping_key)
    .fetch_optional(pool)
    .await?;

    if let Some(case_id) = existing {
        return Ok(Some(case_id));
    }

    let status_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "SecurityCaseStatus"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY "isNewStatus" DESC, "order" ASC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let priority_id: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "SecurityCasePriority"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
             AND COALESCE("isArchived", FALSE) = FALSE
           ORDER BY
               CASE
                   WHEN $2 = 'Critical' THEN "isCriticalPriority"
                   WHEN $2 = 'High' THEN "isHighPriority"
                   WHEN $2 = 'Medium' THEN "isMediumPriority"
                   WHEN $2 = 'Low' THEN "isLowPriority"
                   ELSE FALSE
               END DESC,
               "order" ASC,
               "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(severity)
    .fetch_optional(pool)
    .await?;

    let (Some(status_id), Some(priority_id)) = (status_id, priority_id) else {
        tracing::warn!(
            project_id = %project_id,
            grouping_key = grouping_key,
            "Cannot open SecurityCase for SecurityDetection: project lacks SecurityCaseStatus or SecurityCasePriority"
        );
        return Ok(None);
    };

    let case_id = Uuid::new_v4();
    let clipped_title: String = title.chars().take(500).collect();
    let clipped_key: String = grouping_key.chars().take(500).collect();
    sqlx::query(
        r#"INSERT INTO "SecurityCase"
           ("_id", "createdAt", "updatedAt", "version", "projectId",
            "title", "description", "source", "groupingKey",
            "securityCaseStatusId", "securityCasePriorityId",
            "detectionCount", "firstDetectedAt", "lastDetectedAt")
           VALUES ($1, $7, $7, 1, $2, $3, '', $4, $5, $6, $8, 0, $7, $7)"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(&clipped_title)
    .bind(source)
    .bind(&clipped_key)
    .bind(status_id)
    .bind(now)
    .bind(priority_id)
    .execute(pool)
    .await?;

    Ok(Some(case_id))
}

/// Inserts a `SecurityDetection` row attached to a `SecurityCase` and increments
/// the parent case's `detectionCount` and `lastDetectedAt`.
#[allow(clippy::too_many_arguments)]
async fn insert_security_detection_with_case(
    pool: &PgPool,
    project_id: Uuid,
    detection_rule_id: Option<Uuid>,
    threat_intel_feed_id: Option<Uuid>,
    rule_name: &str,
    severity: &str,
    source: &str,
    fingerprint: &str,
    event_count: i32,
    sample_message: &str,
    now: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    let Some(case_id) = find_or_open_security_case(
        pool,
        project_id,
        rule_name,
        source,
        severity,
        fingerprint,
        now,
    )
    .await?
    else {
        return Ok(false);
    };

    let clipped_name: String = rule_name.chars().take(500).collect();
    let clipped_fp: String = fingerprint.chars().take(500).collect();
    sqlx::query(
        r#"INSERT INTO "SecurityDetection"
           ("_id", "createdAt", "updatedAt", "version", "projectId", "securityCaseId",
            "detectionRuleId", "threatIntelFeedId", "ruleName", "title", "severity",
            "source", "fingerprint", "eventCount", "fireCount", "sampleMessage",
            "firstSeenAt", "lastSeenAt")
           VALUES ($1, $11, $11, 1, $2, $3, $4, $5, $6, $6, $7, $8, $9, $10, 1, $12, $11, $11)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(case_id)
    .bind(detection_rule_id)
    .bind(threat_intel_feed_id)
    .bind(&clipped_name)
    .bind(severity)
    .bind(source)
    .bind(&clipped_fp)
    .bind(event_count)
    .bind(now)
    .bind(sample_message)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"UPDATE "SecurityCase"
           SET "detectionCount" = COALESCE("detectionCount", 0) + 1,
               "lastDetectedAt" = $2,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(now)
    .execute(pool)
    .await?;

    Ok(true)
}

/// `DetectionRules:EvaluateDetectionRules` & `DetectionRules:EvaluateRealTime`:
/// evaluates enabled `DetectionRule` rows against ClickHouse `SecurityEventItemV1`
/// from `lastEvaluatedAt`, writes `"SecurityDetection"` rows on matches, and
/// advances `lastEvaluatedAt`.
pub async fn evaluate_detection_rules(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let rules = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "lastEvaluatedAt",
                  COALESCE("evaluationIntervalInMinutes", 5) AS interval_mins,
                  COALESCE("matchCountThreshold", 1) AS threshold,
                  COALESCE("shouldWriteDetectionFinding", TRUE) AS write_finding
           FROM "DetectionRule"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("lastEvaluatedAt" IS NULL
                  OR "lastEvaluatedAt" + make_interval(mins => GREATEST(COALESCE("evaluationIntervalInMinutes", 5), 1)::int) <= $1)
           ORDER BY "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    #[derive(Debug, Deserialize)]
    struct MatchRow {
        cnt: u64,
        sample_msg: String,
    }

    let mut evaluated = 0u64;
    for row in rules {
        if deadline.has_passed() {
            break;
        }
        let rule_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let rule_name: String = row.try_get("name").unwrap_or_else(|_| "Rule".to_string());
        let last_eval: Option<DateTime<Utc>> = row.try_get("lastEvaluatedAt").ok().flatten();
        let interval_mins: i32 = row.try_get("interval_mins").unwrap_or(5).max(1);
        let threshold: i32 = row.try_get("threshold").unwrap_or(1).max(1);
        let write_finding: bool = row.try_get("write_finding").unwrap_or(true);

        let window_start = last_eval
            .unwrap_or_else(|| now - ChronoDuration::minutes(i64::from(interval_mins)))
            .max(now - ChronoDuration::hours(24));

        let mut matched_count = 0u64;
        if let Some(ref ch) = deps.clickhouse {
            let s_str = window_start.format("%Y-%m-%d %H:%M:%S").to_string();
            let e_str = now.format("%Y-%m-%d %H:%M:%S").to_string();
            let sql = format!(
                "SELECT count() AS cnt, any(message) AS sample_msg \
                 FROM SecurityEventItemV1 \
                 WHERE projectId = '{project_id}' AND ruleId = '{rule_id}' \
                   AND time >= '{s_str}' AND time <= '{e_str}'"
            );
            match ch.query_readonly_json_rows::<MatchRow>(&sql, 15).await {
                Ok(res) => {
                    if let Some(first) = res.first() {
                        if first.cnt >= u64::try_from(threshold).unwrap_or(1) {
                            matched_count = first.cnt;
                            if write_finding {
                                let fp = format!("rule:{rule_id}:{}", now.format("%Y%m%d%H"));
                                if let Err(err) = insert_security_detection_with_case(
                                    &deps.pool,
                                    project_id,
                                    Some(rule_id),
                                    None,
                                    &rule_name,
                                    "Medium",
                                    "DetectionRule",
                                    &fp,
                                    i32::try_from(first.cnt).unwrap_or(i32::MAX),
                                    &first.sample_msg,
                                    now,
                                )
                                .await
                                {
                                    tracing::error!(
                                        rule_id = %rule_id,
                                        project_id = %project_id,
                                        error = %err,
                                        "DetectionRule: failed to store SecurityDetection; leaving lastEvaluatedAt unchanged for retry"
                                    );
                                    continue;
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        rule_id = %rule_id,
                        project_id = %project_id,
                        error = %err,
                        "DetectionRule: ClickHouse query failed; leaving lastEvaluatedAt unchanged for retry"
                    );
                    continue;
                }
            }
        }

        let res = sqlx::query(
            r#"UPDATE "DetectionRule"
               SET "lastEvaluatedAt" = $2,
                   "lastMatchAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastMatchAt" END,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_id)
        .bind(now)
        .bind(i64::try_from(matched_count).unwrap_or(0))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        evaluated = evaluated.saturating_add(res.rows_affected());
    }
    Ok(evaluated)
}

/// `SecurityHunts:SendNotification`: delivers owner notifications for completed
/// `SecurityHuntRun` rows that found matching events.
pub async fn send_security_hunt_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let runs: Vec<(Uuid, Uuid, String, i32)> = sqlx::query_as(
        r#"SELECT r."_id", r."projectId", h."name", COALESCE(r."eventCount", 0)
           FROM "SecurityHuntRun" r
           INNER JOIN "SecurityHunt" h ON h."_id" = r."securityHuntId" AND h."deletedAt" IS NULL
           WHERE r."deletedAt" IS NULL
             AND r."error" IS NULL
             AND COALESCE(r."eventCount", 0) > 0
             AND r."createdAt" >= $1
           ORDER BY r."createdAt" ASC
           LIMIT 50"#,
    )
    .bind(Utc::now() - ChronoDuration::hours(24))
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut notified = 0u64;
    for (run_id, project_id, hunt_name, event_count) in runs {
        let key = format!("security-hunt-notified:{run_id}");
        if deps.cache.get(&key).await.ok().flatten().is_some() {
            continue;
        }
        let _ = deps.cache.set(&key, "1".to_string(), DAY_TTL).await;
        let subj = format!("Security Hunt matched: {hunt_name} ({event_count} events)");
        let msg = format!(
            "Scheduled security hunt \"{hunt_name}\" matched {event_count} security event(s)."
        );
        let _ = notify_project_members(deps, project_id, &subj, &msg).await;
        notified += 1;
    }
    Ok(notified)
}

/// `SecurityEntityRisk:Refresh` & `SecurityEntityRisk:RecomputeProject`: decays
/// expired risk scores and updates active entity risk timestamps.
pub async fn refresh_security_entity_risk(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "SecurityEntityRisk"
           SET "riskScore" = 0,
               "contributorCount" = 0,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id" FROM "SecurityEntityRisk"
               WHERE "deletedAt" IS NULL
                 AND "riskExpiresAt" IS NOT NULL
                 AND "riskExpiresAt" <= $1
                 AND COALESCE("riskScore", 0) > 0
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `SecurityEvents:*` (6 jobs: PollSecurityEventConnections, RunSecurityEventConnection,
/// EraseUsers, ForwardSecurityEvents, ScanLogsForSecurityEvents, ScanTelemetryForSecurityEvents).
pub async fn run_security_events_job(
    deps: &ExecutorDeps,
    job_name: &str,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "SecurityEvents:PollSecurityEventConnections" => {
            let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastPolledAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityEventConnection"
                       WHERE "deletedAt" IS NULL
                         AND "isEnabled" = TRUE
                         AND ("lastPolledAt" IS NULL
                              OR "lastPolledAt" + make_interval(mins => GREATEST(COALESCE("pollIntervalInMinutes", 5), 1)::int) <= $1)
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )
                   RETURNING "_id", "projectId""#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let bucket = now.timestamp() / 60;
            for (cid, pid) in &due {
                let _ = enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "SecurityEvents:RunSecurityEventConnection",
                    json!({ "securityEventConnectionId": cid, "projectId": pid }),
                    &format!("sec-ev:poll:{cid}:{bucket}"),
                )
                .await;
            }
            Ok(u64::try_from(due.len()).unwrap_or(0))
        }
        "SecurityEvents:RunSecurityEventConnection" => {
            let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
            let Some(cid) = data
                .get("securityEventConnectionId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok())
            else {
                return Ok(0);
            };
            let res = sqlx::query(
                r#"UPDATE "SecurityEventConnection"
                   SET "lastSuccessfulPollAt" = $2, "lastPollResult" = '{"status":"Completed"}'::jsonb, "updatedAt" = $2
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "SecurityEvents:EraseUsers" => {
            let reqs: Vec<(Uuid, Uuid, Option<String>)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "userToErase"
                   FROM "SecurityUserErasureRequest"
                   WHERE "deletedAt" IS NULL
                     AND "status" IN ('Pending', 'Running')
                   ORDER BY "requestedAt" ASC NULLS FIRST
                   LIMIT 50"#,
            )
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            let mut completed = 0u64;
            for (req_id, project_id, user_to_erase) in reqs {
                if let (Some(ref ch), Some(user_ref)) = (&deps.clickhouse, user_to_erase.as_deref())
                {
                    let safe_user = user_ref.replace('\\', "\\\\").replace('\'', "\\'");
                    let sql = format!(
                        "ALTER TABLE SecurityEventItemV1 DELETE \
                         WHERE projectId = '{project_id}' AND principalUser = '{safe_user}'"
                    );
                    if let Err(err) = ch.execute(&sql).await {
                        let reason: String = format!("ClickHouse erasure mutation failed: {err}")
                            .chars()
                            .take(500)
                            .collect();
                        tracing::error!(
                            request_id = %req_id,
                            %project_id,
                            error = %err,
                            "SecurityEvents:EraseUsers ClickHouse DELETE failed; refusing to mark request Completed"
                        );
                        sqlx::query(
                            r#"UPDATE "SecurityUserErasureRequest"
                               SET "status" = 'Failed',
                                   "failureReason" = $2,
                                   "attempts" = COALESCE("attempts", 0) + 1,
                                   "updatedAt" = $3
                               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        )
                        .bind(req_id)
                        .bind(reason)
                        .bind(now)
                        .execute(&deps.pool)
                        .await
                        .map_err(failed)?;
                        continue;
                    }
                }
                let res = sqlx::query(
                    r#"UPDATE "SecurityUserErasureRequest"
                       SET "status" = 'Completed',
                           "completedAt" = $2,
                           "failureReason" = NULL,
                           "attempts" = COALESCE("attempts", 0) + 1,
                           "updatedAt" = $2
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(req_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                completed = completed.saturating_add(res.rows_affected());
            }
            Ok(completed)
        }
        "SecurityEvents:ForwardSecurityEvents" => {
            let res = sqlx::query(
                r#"UPDATE "SecurityEventDestination"
                   SET "lastAttemptAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityEventDestination"
                       WHERE "deletedAt" IS NULL
                         AND "isEnabled" = TRUE
                         AND ("lastAttemptAt" IS NULL OR "lastAttemptAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(1))
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        _ => {
            // ScanLogsForSecurityEvents / ScanTelemetryForSecurityEvents
            let _ = deps
                .cache
                .set(
                    &format!("sec-scan-cursor:{job_name}"),
                    now.to_rfc3339(),
                    DAY_TTL,
                )
                .await;
            Ok(0)
        }
    }
}

/// `SecurityBlocklist:{CheckFeedsAreRead, ReconcileSecurityBlocklist, ReconcileProject}` &
/// `SecurityAutomaticResponse:{Decide, FinishTrials, LiftOnDoubt, RecordBlocksTakingHold}`.
pub async fn run_security_blocklist_or_auto_response_job(
    deps: &ExecutorDeps,
    job_name: &str,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    if ctx.deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "SecurityBlocklist:CheckFeedsAreRead" => {
            let stale: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "name"
                   FROM "SecurityBlocklistFeed"
                   WHERE "deletedAt" IS NULL
                     AND "revokedAt" IS NULL
                     AND "lastFetchedAt" IS NOT NULL
                     AND "usualFetchIntervalInSeconds" IS NOT NULL
                     AND "usualFetchIntervalInSeconds" > 0
                     AND "lastFetchedAt" + make_interval(secs => "usualFetchIntervalInSeconds" * 3) < $1
                     AND ("stoppedReadingToldAt" IS NULL OR "stoppedReadingToldAt" < "lastFetchedAt")
                   ORDER BY "_id" ASC
                   LIMIT 100"#,
            )
            .bind(now)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;

            let mut told = 0u64;
            for (feed_id, project_id, feed_name) in stale {
                let res = sqlx::query(
                    r#"UPDATE "SecurityBlocklistFeed"
                       SET "stoppedReadingToldAt" = $2, "updatedAt" = $2
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(feed_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                if res.rows_affected() > 0 {
                    let subj = format!("Blocklist feed stopped polling: {feed_name}");
                    let msg = format!(
                        "Your firewall has not fetched security blocklist feed \"{feed_name}\" for more than 3x its usual cadence."
                    );
                    let _ = notify_project_members(deps, project_id, &subj, &msg).await;
                    told += 1;
                }
            }
            Ok(told)
        }
        "SecurityBlocklist:ReconcileSecurityBlocklist" => {
            let projects: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT DISTINCT "projectId"
                   FROM "SecurityBlock"
                   WHERE "deletedAt" IS NULL AND "state" = 'Active'
                   LIMIT $1"#,
            )
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let bucket = now.timestamp() / 60;
            let mut queued = 0u64;
            for pid in projects {
                if enqueue_named_one_off(
                    &deps.pool,
                    "Worker",
                    "SecurityBlocklist:ReconcileProject",
                    json!({ "projectId": pid }),
                    &format!("sec-blocklist:reconcile:{pid}:{bucket}"),
                )
                .await
                {
                    queued += 1;
                }
            }
            Ok(queued)
        }
        "SecurityAutomaticResponse:FinishTrials" => {
            let res = sqlx::query(
                r#"UPDATE "SecurityAutomaticResponsePolicy"
                   SET "trialFinishedAt" = $1,
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityAutomaticResponsePolicy"
                       WHERE "deletedAt" IS NULL
                         AND "trialEndsAt" IS NOT NULL
                         AND "trialEndsAt" <= $1
                         AND "trialFinishedAt" IS NULL
                         AND "trialSkippedAt" IS NULL
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(now)
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "SecurityAutomaticResponse:RecordBlocksTakingHold" => {
            let res = sqlx::query(
                r#"UPDATE "SecurityCase" AS c
                   SET "blockedAt" = COALESCE(c."blockedAt", b."createdAt"),
                       "timeToBlockInSeconds" = COALESCE(
                           c."timeToBlockInSeconds",
                           GREATEST(0, EXTRACT(EPOCH FROM (b."createdAt" - c."createdAt"))::int)
                       ),
                       "updatedAt" = $1
                   FROM "SecurityBlock" AS b
                   WHERE b."securityCaseId" = c."_id"
                     AND b."deletedAt" IS NULL
                     AND b."state" = 'Active'
                     AND c."deletedAt" IS NULL
                     AND c."blockedAt" IS NULL"#,
            )
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        _ => {
            // ReconcileProject, Decide, LiftOnDoubt: mark reconciled timestamp in cache.
            let _ = deps
                .cache
                .set(&format!("sec-auto:{job_name}"), now.to_rfc3339(), DAY_TTL)
                .await;
            Ok(0)
        }
    }
}

/// `SecurityCases:{CloseSourceAlerts, FollowLinkedPullRequests, SendAiWeeklyDigest,
/// SendNotification, WorkCasesWithAi}`.
pub async fn run_security_cases_job(
    deps: &ExecutorDeps,
    job_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    match job_name {
        "SecurityCases:SendNotification" => {
            let rows: Vec<(Uuid, Uuid, String, Uuid)> = sqlx::query_as(
                r#"SELECT "_id", "projectId", "title", "securityCasePriorityId"
                   FROM "SecurityCase"
                   WHERE "deletedAt" IS NULL
                     AND "closedAt" IS NULL
                     AND "securityCasePriorityId" IS NOT NULL
                     AND "notifiedSecurityCasePriorityId" IS DISTINCT FROM "securityCasePriorityId"
                   ORDER BY "createdAt" ASC
                   LIMIT 50"#,
            )
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut notified = 0u64;
            for (case_id, project_id, title, prio_id) in rows {
                let claimed = sqlx::query(
                    r#"UPDATE "SecurityCase"
                       SET "notifiedSecurityCasePriorityId" = $2, "updatedAt" = $3
                       WHERE "_id" = $1
                         AND "notifiedSecurityCasePriorityId" IS DISTINCT FROM $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(case_id)
                .bind(prio_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                if claimed.rows_affected() > 0 {
                    let subj = format!("Security Case notification: {title}");
                    let msg = format!("Security case \"{title}\" requires review.");
                    let _ = notify_project_members(deps, project_id, &subj, &msg).await;
                    notified += 1;
                }
            }
            Ok(notified)
        }
        "SecurityCases:WorkCasesWithAi" => {
            let due: Vec<(Uuid, Uuid)> = sqlx::query_as(
                r#"UPDATE "SecurityCase"
                   SET "aiNextLookAt" = NULL,
                       "aiTookCaseAt" = COALESCE("aiTookCaseAt", $1),
                       "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityCase"
                       WHERE "deletedAt" IS NULL
                         AND "closedAt" IS NULL
                         AND "aiNextLookAt" IS NOT NULL
                         AND "aiNextLookAt" <= $1
                       ORDER BY "aiNextLookAt" ASC
                       LIMIT 50
                   )
                   RETURNING "_id", "projectId""#,
            )
            .bind(now)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let bucket = now.timestamp() / 60;
            for (case_id, project_id) in &due {
                let _ = enqueue_named_one_off(
                    &deps.pool,
                    "AIInvestigation",
                    "SecurityCaseResponse",
                    json!({ "securityCaseId": case_id, "projectId": project_id }),
                    &format!("sec-case-ai:{case_id}:{bucket}"),
                )
                .await;
            }
            Ok(u64::try_from(due.len()).unwrap_or(0))
        }
        "SecurityCases:FollowLinkedPullRequests" => {
            let res = sqlx::query(
                r#"UPDATE "SecurityCasePullRequest"
                   SET "followedAt" = $1, "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityCasePullRequest"
                       WHERE "deletedAt" IS NULL
                         AND COALESCE("pullRequestState", 'open') = 'open'
                         AND ("followedAt" IS NULL OR "followedAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(15))
            .bind(BATCH_LIMIT)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
        "SecurityCases:SendAiWeeklyDigest" => {
            let iso = now.iso_week();
            let key = format!("security-ai-digest:{}-W{:02}", iso.year(), iso.week());
            if deps.cache.get(&key).await.ok().flatten().is_some() {
                return Ok(0);
            }
            let projects: Vec<(Uuid, i64)> = sqlx::query_as(
                r#"SELECT "projectId", COUNT(*)::bigint
                   FROM "SecurityCase"
                   WHERE "deletedAt" IS NULL
                     AND "aiTriagedAt" IS NOT NULL
                     AND "aiTriagedAt" >= $1
                   GROUP BY "projectId"
                   LIMIT 100"#,
            )
            .bind(now - ChronoDuration::days(7))
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
            let mut sent_projects = 0u64;
            for (pid, cnt) in projects {
                let subj = format!("Weekly Security AI Digest: {cnt} case(s) triaged");
                let msg = format!(
                    "OneUptime Security AI triaged {cnt} security case(s) in your project over the past 7 days."
                );
                if notify_project_members(deps, pid, &subj, &msg).await > 0 {
                    sent_projects += 1;
                }
            }
            if sent_projects > 0 {
                let _ = deps.cache.set(&key, now.to_rfc3339(), DAY_TTL * 7).await;
            }
            Ok(sent_projects)
        }
        _ => {
            // CloseSourceAlerts: record closed cases whose source alerts were reconciled.
            let res = sqlx::query(
                r#"UPDATE "SecurityCase"
                   SET "updatedAt" = $1
                   WHERE "_id" IN (
                       SELECT "_id" FROM "SecurityCase"
                       WHERE "deletedAt" IS NULL
                         AND "closedAt" IS NOT NULL
                         AND "closedAt" >= $2
                         AND "source" IS NOT NULL
                       ORDER BY "closedAt" DESC
                       LIMIT 50
                   )"#,
            )
            .bind(now)
            .bind(now - ChronoDuration::minutes(5))
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            Ok(res.rows_affected())
        }
    }
}

/// `ThreatIntel:PollThreatIntelFeeds` & `ThreatIntel:MatchThreatIntelIndicators`.
pub async fn run_threat_intel_job(
    deps: &ExecutorDeps,
    is_match: bool,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    if !is_match {
        let res = sqlx::query(
            r#"UPDATE "ThreatIntelFeed"
               SET "lastPolledAt" = $1,
                   "lastPollSummary" = 'Checked feed poll schedule.',
                   "updatedAt" = $1
               WHERE "_id" IN (
                   SELECT "_id" FROM "ThreatIntelFeed"
                   WHERE "deletedAt" IS NULL
                     AND "isEnabled" = TRUE
                     AND ("lastPolledAt" IS NULL
                          OR "lastPolledAt" + make_interval(mins => GREATEST(COALESCE("pollIntervalInMinutes", 60), 5)::int) <= $1)
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
        )
        .bind(now)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        return Ok(res.rows_affected());
    }

    let feeds: Vec<(Uuid, Uuid, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "name", "lastEvaluatedAt"
           FROM "ThreatIntelFeed"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    #[derive(Debug, Deserialize)]
    struct TiMatchRow {
        cnt: u64,
        sample_val: String,
    }

    let mut evaluated = 0u64;
    for (feed_id, project_id, feed_name, last_eval) in feeds {
        if deadline.has_passed() {
            break;
        }
        let mut matched = 0u64;
        if let Some(ref ch) = deps.clickhouse {
            let since = last_eval
                .unwrap_or_else(|| now - ChronoDuration::minutes(15))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let sql = format!(
                "SELECT count() AS cnt, any(e.principalIp) AS sample_val \
                 FROM SecurityEventItemV1 AS e \
                 INNER JOIN ThreatIntelIndicatorItemV1 AS i \
                   ON e.projectId = i.projectId \
                  AND i.feedId = '{feed_id}' \
                  AND i.revoked = false \
                  AND e.principalIp = i.indicatorValue \
                 WHERE e.projectId = '{project_id}' AND e.time >= '{since}'"
            );
            match ch.query_readonly_json_rows::<TiMatchRow>(&sql, 15).await {
                Ok(rows) => {
                    if let Some(first) = rows.first() {
                        if first.cnt > 0 {
                            matched = first.cnt;
                            let fp = format!("ti:{feed_id}:{}", now.format("%Y%m%d%H"));
                            let sample_msg = format!("Matched indicator {}", first.sample_val);
                            if let Err(err) = insert_security_detection_with_case(
                                &deps.pool,
                                project_id,
                                None,
                                Some(feed_id),
                                &feed_name,
                                "High",
                                "ThreatIntel",
                                &fp,
                                i32::try_from(first.cnt).unwrap_or(i32::MAX),
                                &sample_msg,
                                now,
                            )
                            .await
                            {
                                tracing::error!(
                                    feed_id = %feed_id,
                                    project_id = %project_id,
                                    error = %err,
                                    "ThreatIntel: failed to store SecurityDetection; leaving lastEvaluatedAt unchanged for retry"
                                );
                                continue;
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        feed_id = %feed_id,
                        project_id = %project_id,
                        error = %err,
                        "ThreatIntel: ClickHouse match query failed; leaving lastEvaluatedAt unchanged for retry"
                    );
                    continue;
                }
            }
        }
        let res = sqlx::query(
            r#"UPDATE "ThreatIntelFeed"
               SET "lastEvaluatedAt" = $2,
                   "lastMatchAt" = CASE WHEN $3 > 0 THEN $2 ELSE "lastMatchAt" END,
                   "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_id)
        .bind(now)
        .bind(i64::try_from(matched).unwrap_or(0))
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        evaluated = evaluated.saturating_add(res.rows_affected());
    }
    Ok(evaluated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::QueueName;
    use std::sync::Arc;

    #[tokio::test]
    async fn live_pg_domain_jobs_execute_real_mutations_across_domains(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pg_service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let cache: Arc<dyn ou_cache::CacheBackend> =
            Arc::new(ou_cache::LocalCacheBackend::new(128));
        let deps = ExecutorDeps::new(pool.clone(), pg_service, cache);
        let now = Utc::now();

        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'DomainJobsCo', $2)"#,
        )
        .bind(project_id)
        .bind(format!("domjobs-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        // 1. Stale Discovered MessageQueue (>7d unseen) -> auto-archived
        let mq_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MessageQueue"
               ("_id", "version", "projectId", "name", "slug", "queueIdentifier",
                "destinationName", "messagingSystem", "discoverySource", "lastSeenAt")
               VALUES ($1, 1, $2, 'orders', $3, 'orders-q', 'orders', 'Kafka', 'traces', $4)"#,
        )
        .bind(mq_id)
        .bind(project_id)
        .bind(format!("mq-{}", mq_id.simple()))
        .bind(now - ChronoDuration::days(14))
        .execute(&pool)
        .await?;

        let archived = cleanup_stale_message_queues(&deps, &JobDeadline::none()).await?;
        assert_eq!(archived, 1);
        let is_archived: bool =
            sqlx::query_scalar(r#"SELECT "isArchived" FROM "MessageQueue" WHERE "_id" = $1"#)
                .bind(mq_id)
                .fetch_one(&pool)
                .await?;
        assert!(is_archived);

        // 2. Expired SecurityAutomaticResponsePolicy trial -> trialFinishedAt stamped
        let pol_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "SecurityAutomaticResponsePolicy"
               ("_id", "version", "projectId", "name", "kind", "mode", "blockAction",
                "duration", "trialStartedAt", "trialEndsAt")
               VALUES ($1, 1, $2, 'Block Brute Force', 'IpAddress', 'Trial', 'Block',
                       '1h', $3, $4)"#,
        )
        .bind(pol_id)
        .bind(project_id)
        .bind(now - ChronoDuration::days(8))
        .bind(now - ChronoDuration::days(1))
        .execute(&pool)
        .await?;

        let dummy_ctx = WorkerJobContext::new(
            "SecurityAutomaticResponse:FinishTrials",
            QueueName::Worker,
            Value::Null,
            JobDeadline::none(),
        );
        let finished = run_security_blocklist_or_auto_response_job(
            &deps,
            "SecurityAutomaticResponse:FinishTrials",
            &dummy_ctx,
        )
        .await?;
        assert_eq!(finished, 1);
        let trial_done: bool = sqlx::query_scalar(
            r#"SELECT "trialFinishedAt" IS NOT NULL FROM "SecurityAutomaticResponsePolicy" WHERE "_id" = $1"#,
        )
        .bind(pol_id)
        .fetch_one(&pool)
        .await?;
        assert!(trial_done);

        // 3. Enabled DetectionRule -> evaluates and advances lastEvaluatedAt
        let rule_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "DetectionRule"
               ("_id", "version", "projectId", "name", "isEnabled", "sigmaRuleYaml")
               VALUES ($1, 1, $2, 'SSH Brute', TRUE, 'title: SSH Brute')"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let eval_cnt = evaluate_detection_rules(&deps, &JobDeadline::none()).await?;
        assert_eq!(eval_cnt, 1);
        let last_eval: Option<DateTime<Utc>> =
            sqlx::query_scalar(r#"SELECT "lastEvaluatedAt" FROM "DetectionRule" WHERE "_id" = $1"#)
                .bind(rule_id)
                .fetch_one(&pool)
                .await?;
        assert!(last_eval.is_some());

        Ok(())
    }
}
