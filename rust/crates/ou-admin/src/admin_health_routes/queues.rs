//! Background queue & job failure diagnostics (`GET /api/admin/health/job-failures`,
//! `GET /api/admin/health/queue-failures`) and per-queue / per-job failed-job retry & discard
//! (`POST /api/admin/health/queues/{queue_name}/failed-jobs/{retry,discard}`),
//! matching Node's `AdminHealthJobFailures.ts`, `AdminHealthFailedJobs.ts`,
//! `QueueFailures.ts`, and `QueueFailedJobsAudit.ts`.

use std::collections::{BTreeMap, HashMap};

use axum::body::Bytes;
use axum::extract::{Extension, Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_jobs::{queue_of, QUEUE_OF_SQL};
use ou_log_redaction::scrub_secrets_from_message;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row as _};

use crate::instance_health_log::{self, InstanceHealthLogEntry};
use crate::master_admin_auth::MasterAdminPrincipal;
use crate::support_bundle_probes::{
    clip_chars, job_group_name, job_name_of, QUEUE_JOB_NAME_MAX_LENGTH, SUPPORT_QUEUE_NAMES,
};
use crate::AdminState;

use super::{bad_data, json_ok, pg_table_exists, server_error};

/// Maximum length of a grouped failure reason line (`QUEUE_FAILURE_REASON_LENGTH`).
const QUEUE_FAILURE_REASON_LENGTH: usize = 300;
/// Maximum number of grouped failure reasons shown per queue (`QUEUE_FAILURE_REASONS_LISTED`).
const QUEUE_FAILURE_REASONS_LISTED: usize = 5;

/// First line of a scrubbed failure message, trimmed and capped to
/// [`QUEUE_FAILURE_REASON_LENGTH`] characters (`QueueFailures.ts::firstLineOf`).
pub(super) fn scrubbed_first_line(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let scrubbed = scrub_secrets_from_message(raw);
    let first = scrubbed.split(['\r', '\n']).next().unwrap_or("").trim();
    if first.is_empty() {
        return None;
    }
    Some(clip_chars(first, QUEUE_FAILURE_REASON_LENGTH))
}

/// Validates that `requested` is one of [`SUPPORT_QUEUE_NAMES`] (`AdminHealthFailedJobs.ts::getSupportQueue`).
pub(super) fn validate_support_queue(requested: &str) -> Result<&'static str, String> {
    SUPPORT_QUEUE_NAMES
        .iter()
        .copied()
        .find(|name| *name == requested)
        .ok_or_else(|| {
            format!(
                "OneUptime Health reports on no queue named {requested}. Name one of its queues: {}.",
                SUPPORT_QUEUE_NAMES.join(", ")
            )
        })
}

/// Parses optional `{ "job": "<jobGroupName>" }` from the POST body
/// (`AdminHealthFailedJobs.ts::getRequestedJobName`).
pub(super) fn parse_requested_job_name(raw_body: &Bytes) -> Result<Option<String>, String> {
    if raw_body.is_empty() {
        return Ok(None);
    }
    let body: Value = serde_json::from_slice(raw_body)
        .map_err(|_| "Request body must be valid JSON.".to_string())?;
    let Some(obj) = body.as_object() else {
        return Ok(None);
    };
    let Some(value) = obj.get("job") else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    let Some(text) = value.as_str() else {
        return Err(format!(
            "\"job\" must name a job as OneUptime Health lists it, in text of at most {QUEUE_JOB_NAME_MAX_LENGTH} characters. Leave it out to act on every failed job of the queue."
        ));
    };
    if text.is_empty() {
        return Ok(None);
    }
    if text.trim().is_empty() || text.chars().count() > QUEUE_JOB_NAME_MAX_LENGTH {
        return Err(format!(
            "\"job\" must name a job as OneUptime Health lists it, in text of at most {QUEUE_JOB_NAME_MAX_LENGTH} characters. Leave it out to act on every failed job of the queue."
        ));
    }
    Ok(Some(text.to_string()))
}

struct JobFailureAcc {
    last_hour: u64,
    last_fifteen: u64,
    first_at: DateTime<Utc>,
    last_at: DateTime<Utc>,
    latest_reason: String,
}

/// `GET /api/admin/health/job-failures` (`AdminHealthJobFailures.ts::getJobFailuresAnswer`).
pub(super) async fn collect_job_failures(state: &AdminState) -> Value {
    let now = Utc::now();
    let checked_at = now.to_rfc3339();
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "isChecked": false,
            "checkedAt": checked_at,
            "jobs": [],
        });
    };

    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return json!({
            "isChecked": true,
            "checkedAt": checked_at,
            "jobs": [],
        });
    }

    let rows = match sqlx::query(
        r#"
        SELECT "queue", "payload", "last_error", "failed_at"
        FROM "ou_job_dead_letters"
        ORDER BY "failed_at" DESC
        "#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(error = %err, "Could not read job failures from ou_job_dead_letters.");
            return json!({
                "isChecked": false,
                "checkedAt": checked_at,
                "jobs": [],
            });
        }
    };

    let hour_cutoff = now - ChronoDuration::hours(1);
    let fifteen_cutoff = now - ChronoDuration::minutes(15);

    let mut kept_by_group: HashMap<(String, String), u64> = HashMap::new();
    let mut recent: HashMap<(String, String), JobFailureAcc> = HashMap::new();

    for row in rows {
        let queue: String = row.try_get("queue").unwrap_or_default();
        let payload: Value = row.try_get("payload").unwrap_or(Value::Null);
        let failed_at: DateTime<Utc> = row.try_get("failed_at").unwrap_or(now);
        let raw_error: Option<String> = row.try_get("last_error").ok().flatten();
        let group = job_group_name(&job_name_of(&queue, &payload));
        let key = (queue_of(&queue).to_string(), group);

        *kept_by_group.entry(key.clone()).or_insert(0) += 1;

        if failed_at < hour_cutoff {
            continue;
        }
        let reason = scrubbed_first_line(raw_error.as_deref())
            .unwrap_or_else(|| "Unknown error".to_string());
        let is_fifteen = failed_at >= fifteen_cutoff;

        recent
            .entry(key)
            .and_modify(|acc| {
                acc.last_hour += 1;
                if is_fifteen {
                    acc.last_fifteen += 1;
                }
                if failed_at < acc.first_at {
                    acc.first_at = failed_at;
                }
                if failed_at > acc.last_at {
                    acc.last_at = failed_at;
                    acc.latest_reason = reason.clone();
                }
            })
            .or_insert(JobFailureAcc {
                last_hour: 1,
                last_fifteen: u64::from(is_fifteen),
                first_at: failed_at,
                last_at: failed_at,
                latest_reason: reason,
            });
    }

    let mut items: Vec<((String, String), JobFailureAcc)> = recent.into_iter().collect();
    items.sort_by(|((qa, ja), a), ((qb, jb), b)| {
        b.last_fifteen
            .cmp(&a.last_fifteen)
            .then_with(|| b.last_hour.cmp(&a.last_hour))
            .then_with(|| b.last_at.cmp(&a.last_at))
            .then_with(|| qa.cmp(qb))
            .then_with(|| ja.cmp(jb))
    });
    items.truncate(100);

    let jobs: Vec<Value> = items
        .into_iter()
        .map(|((queue, job), acc)| {
            let kept = kept_by_group
                .get(&(queue.clone(), job.clone()))
                .copied()
                .unwrap_or(0);
            json!({
                "queue": queue,
                "job": job,
                "lastHour": acc.last_hour,
                "lastFifteenMinutes": acc.last_fifteen,
                "firstAt": acc.first_at.to_rfc3339(),
                "lastAt": acc.last_at.to_rfc3339(),
                "reason": acc.latest_reason,
                "kept": kept,
            })
        })
        .collect();

    json!({
        "isChecked": true,
        "checkedAt": checked_at,
        "jobs": jobs,
    })
}

pub(crate) async fn handle_get_job_failures(State(state): State<AdminState>) -> Response {
    json_ok(collect_job_failures(&state).await)
}

struct ReasonGroup {
    reason: Option<String>,
    count: u64,
    last_failed_at: Option<DateTime<Utc>>,
}

/// `GET /api/admin/health/queue-failures` (`QueueFailures.ts`).
pub(super) async fn collect_queue_failures(state: &AdminState) -> Value {
    let Some(pool) = state.postgres_pool() else {
        return json!({
            "checked": false,
            "queues": [],
            "unreadQueues": [],
        });
    };

    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return json!({
            "checked": true,
            "queues": [],
            "unreadQueues": [],
        });
    }

    let waiting_by_queue: HashMap<String, i64> = if pg_table_exists(pool, "ou_jobs").await {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT {QUEUE_OF_SQL} AS "of_queue", COUNT(*) AS cnt FROM "ou_jobs"
               WHERE "status" = 'queued' GROUP BY 1"#
        )))
        .fetch_all(pool)
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            (
                row.try_get::<String, _>("of_queue").unwrap_or_default(),
                row.try_get::<i64, _>("cnt").unwrap_or(0),
            )
        })
        .collect()
    } else {
        HashMap::new()
    };

    let rows = match sqlx::query(
        r#"
        SELECT "queue", "last_error", "failed_at"
        FROM "ou_job_dead_letters"
        ORDER BY "failed_at" DESC
        "#,
    )
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(error = %err, "Could not read queue failures from ou_job_dead_letters.");
            return json!({
                "checked": false,
                "queues": [],
                "unreadQueues": [],
            });
        }
    };

    let mut by_queue: BTreeMap<String, (u64, BTreeMap<Option<String>, ReasonGroup>)> =
        BTreeMap::new();
    for row in rows {
        let queue: String = row.try_get("queue").unwrap_or_default();
        let raw_error: Option<String> = row.try_get("last_error").ok().flatten();
        let failed_at: Option<DateTime<Utc>> = row.try_get("failed_at").ok().flatten();
        let reason = scrubbed_first_line(raw_error.as_deref());

        let (total_failed, reasons_map) = by_queue
            .entry(queue_of(&queue).to_string())
            .or_insert_with(|| (0, BTreeMap::new()));
        *total_failed += 1;

        reasons_map
            .entry(reason.clone())
            .and_modify(|group| {
                group.count += 1;
                if let Some(at) = failed_at {
                    if group.last_failed_at.is_none_or(|prev| at > prev) {
                        group.last_failed_at = Some(at);
                    }
                }
            })
            .or_insert(ReasonGroup {
                reason,
                count: 1,
                last_failed_at: failed_at,
            });
    }

    let mut queue_entries: Vec<(String, u64, Vec<Value>)> = by_queue
        .into_iter()
        .map(|(queue_name, (failed, reasons_map))| {
            let mut groups: Vec<ReasonGroup> = reasons_map.into_values().collect();
            groups.sort_by(|a, b| {
                b.count
                    .cmp(&a.count)
                    .then_with(|| b.last_failed_at.cmp(&a.last_failed_at))
            });
            groups.truncate(QUEUE_FAILURE_REASONS_LISTED);
            let reasons: Vec<Value> = groups
                .into_iter()
                .map(|group| {
                    json!({
                        "reason": group.reason,
                        "count": group.count,
                        "lastFailedAt": group.last_failed_at.map(|t| t.to_rfc3339()),
                    })
                })
                .collect();
            (queue_name, failed, reasons)
        })
        .collect();

    queue_entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

    let queues: Vec<Value> = queue_entries
        .into_iter()
        .map(|(queue_name, failed, reasons)| {
            let waiting = waiting_by_queue.get(&queue_name).copied().unwrap_or(0);
            json!({
                "queueName": queue_name,
                "failed": failed,
                "keptFailed": failed,
                "waiting": waiting,
                "reasons": reasons,
            })
        })
        .collect();

    json!({
        "checked": true,
        "queues": queues,
        "unreadQueues": [],
    })
}

pub(crate) async fn handle_get_queue_failures(State(state): State<AdminState>) -> Response {
    json_ok(collect_queue_failures(&state).await)
}

/// Retries dead-letter jobs for `queue_name` and its parts (and optionally a single normalized
/// `job_name`). Each goes back under the name it was kept under.
pub(super) async fn retry_queue_dead_letters(
    pool: &PgPool,
    queue_name: Option<&str>,
    job_name: Option<&str>,
) -> Result<u64, sqlx::Error> {
    if !pg_table_exists(pool, "ou_job_dead_letters").await
        || !pg_table_exists(pool, "ou_jobs").await
    {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let rows = match queue_name {
        Some(q) => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"
                SELECT "id", "queue", "payload"
                FROM "ou_job_dead_letters"
                WHERE $1 IN ("queue", {QUEUE_OF_SQL})
                FOR UPDATE
                "#
            )))
            .bind(q)
            .fetch_all(&mut *tx)
            .await?
        }
        None => {
            sqlx::query(
                r#"
                SELECT "id", "queue", "payload"
                FROM "ou_job_dead_letters"
                FOR UPDATE
                "#,
            )
            .fetch_all(&mut *tx)
            .await?
        }
    };

    let mut matched: Vec<(i64, String, Value)> = Vec::new();
    for row in rows {
        let id: i64 = row.try_get("id")?;
        let queue: String = row.try_get("queue")?;
        let payload: Value = row.try_get("payload")?;
        if let Some(target_job) = job_name {
            if job_group_name(&job_name_of(&queue, &payload)) != target_job {
                continue;
            }
        }
        matched.push((id, queue, payload));
    }

    if matched.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }

    let ids: Vec<i64> = matched.iter().map(|(id, _, _)| *id).collect();
    sqlx::query(r#"DELETE FROM "ou_job_dead_letters" WHERE "id" = ANY($1)"#)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;

    let mut requeued: u64 = 0;
    for (_, queue, payload) in matched {
        sqlx::query(
            r#"
            INSERT INTO "ou_jobs" ("queue", "payload", "status", "attempts", "available_at")
            VALUES ($1, $2, 'queued', 0, NOW())
            "#,
        )
        .bind(queue)
        .bind(payload)
        .execute(&mut *tx)
        .await?;
        requeued += 1;
    }
    tx.commit().await?;
    Ok(requeued)
}

/// Discards dead-letter jobs for `queue_name` and its parts (and optionally a single normalized
/// `job_name`).
async fn discard_queue_dead_letters(
    pool: &PgPool,
    queue_name: &str,
    job_name: Option<&str>,
) -> Result<u64, sqlx::Error> {
    if !pg_table_exists(pool, "ou_job_dead_letters").await {
        return Ok(0);
    }
    let Some(target_job) = job_name else {
        let res = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"DELETE FROM "ou_job_dead_letters" WHERE $1 IN ("queue", {QUEUE_OF_SQL})"#
        )))
        .bind(queue_name)
        .execute(pool)
        .await?;
        return Ok(res.rows_affected());
    };

    let mut tx = pool.begin().await?;
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"
        SELECT "id", "queue", "payload"
        FROM "ou_job_dead_letters"
        WHERE $1 IN ("queue", {QUEUE_OF_SQL})
        FOR UPDATE
        "#
    )))
    .bind(queue_name)
    .fetch_all(&mut *tx)
    .await?;

    let mut ids: Vec<i64> = Vec::new();
    for row in rows {
        let id: i64 = row.try_get("id")?;
        let queue: String = row.try_get("queue")?;
        let payload: Value = row.try_get("payload")?;
        if job_group_name(&job_name_of(&queue, &payload)) == target_job {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        tx.commit().await?;
        return Ok(0);
    }
    let res = sqlx::query(r#"DELETE FROM "ou_job_dead_letters" WHERE "id" = ANY($1)"#)
        .bind(&ids)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(res.rows_affected())
}

/// Writes an `InstanceHealthLog` entry matching Node's `QueueFailedJobsAudit.record`.
pub(super) async fn record_failed_jobs_audit(
    state: &AdminState,
    action: &'static str,
    queue: &str,
    job: Option<&str>,
    count: u64,
    user_id: Option<&str>,
) {
    let is_retry = action == "retry";
    let event_type = if is_retry {
        "FailedJobsRetried"
    } else {
        "FailedJobsDiscarded"
    };
    let template = match (is_retry, job.is_some(), count == 1) {
        (true, true, true) => {
            "{{who}} retried {{count}} failed {{job}} job of the {{queue}} queue: it runs once more."
        }
        (true, true, false) => {
            "{{who}} retried {{count}} failed {{job}} jobs of the {{queue}} queue: each runs once more."
        }
        (true, false, true) => {
            "{{who}} retried {{count}} failed job of the {{queue}} queue: it runs once more."
        }
        (true, false, false) => {
            "{{who}} retried {{count}} failed jobs of the {{queue}} queue: each runs once more."
        }
        (false, true, true) => {
            "{{who}} discarded {{count}} failed {{job}} job of the {{queue}} queue: it was removed with its data."
        }
        (false, true, false) => {
            "{{who}} discarded {{count}} failed {{job}} jobs of the {{queue}} queue: each was removed with its data."
        }
        (false, false, true) => {
            "{{who}} discarded {{count}} failed job of the {{queue}} queue: it was removed with its data."
        }
        (false, false, false) => {
            "{{who}} discarded {{count}} failed jobs of the {{queue}} queue: each was removed with its data."
        }
    };

    let mut values = Map::new();
    values.insert("who".to_string(), instance_health_log::who(user_id));
    values.insert("count".to_string(), json!(count));
    values.insert("queue".to_string(), Value::String(queue.to_string()));
    if let Some(job_name) = job {
        values.insert("job".to_string(), Value::String(job_name.to_string()));
    }

    let entry = InstanceHealthLogEntry {
        event_type,
        status: "Succeeded",
        template: template.to_string(),
        values,
        metadata: json!({
            "action": action,
            "queue": queue,
            "job": job,
            "count": count,
            "byUserId": user_id,
        }),
        completed_at: Some(Utc::now()),
    };

    tracing::info!(operator_notice = true, "{}", entry.message());

    let Some(pool) = state.postgres_pool() else {
        return;
    };
    if !pg_table_exists(pool, "InstanceHealthLog").await {
        return;
    }
    if let Err(err) = entry.write(pool).await {
        tracing::error!(
            error = %err,
            queue = %queue,
            action = %action,
            "Could not record failed-jobs action in OneUptime Health > Instance Logs."
        );
    }
}

pub(crate) async fn handle_post_queue_failed_jobs_retry(
    State(state): State<AdminState>,
    Path(queue_name): Path<String>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let queue = match validate_support_queue(queue_name.trim()) {
        Ok(q) => q,
        Err(msg) => return bad_data(&headers, &msg),
    };
    let job = match parse_requested_job_name(&raw_body) {
        Ok(j) => j,
        Err(msg) => return bad_data(&headers, &msg),
    };
    let count = match state.postgres_pool() {
        Some(pool) => match retry_queue_dead_letters(pool, Some(queue), job.as_deref()).await {
            Ok(n) => n,
            Err(err) => {
                tracing::error!(error = %err, queue = %queue, "failed to retry dead-letter jobs");
                return server_error(&headers, "Failed to re-queue failed jobs.");
            }
        },
        None => 0,
    };
    record_failed_jobs_audit(
        &state,
        "retry",
        queue,
        job.as_deref(),
        count,
        principal.user_id.as_deref(),
    )
    .await;
    json_ok(json!({
        "queue": queue,
        "job": job,
        "action": "retry",
        "count": count,
    }))
}

pub(crate) async fn handle_post_queue_failed_jobs_discard(
    State(state): State<AdminState>,
    Path(queue_name): Path<String>,
    Extension(principal): Extension<MasterAdminPrincipal>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let queue = match validate_support_queue(queue_name.trim()) {
        Ok(q) => q,
        Err(msg) => return bad_data(&headers, &msg),
    };
    let job = match parse_requested_job_name(&raw_body) {
        Ok(j) => j,
        Err(msg) => return bad_data(&headers, &msg),
    };
    let count = match state.postgres_pool() {
        Some(pool) => match discard_queue_dead_letters(pool, queue, job.as_deref()).await {
            Ok(n) => n,
            Err(err) => {
                tracing::error!(error = %err, queue = %queue, "failed to discard dead-letter jobs");
                return server_error(&headers, "Failed to discard failed jobs.");
            }
        },
        None => 0,
    };
    record_failed_jobs_audit(
        &state,
        "discard",
        queue,
        job.as_deref(),
        count,
        principal.user_id.as_deref(),
    )
    .await;
    json_ok(json!({
        "queue": queue,
        "job": job,
        "action": "discard",
        "count": count,
    }))
}
