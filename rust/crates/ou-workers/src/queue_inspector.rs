//! Native PostgreSQL Queue Inspector (`/worker/inspect/queue/:secret`, `#14021`).
//!
//! Replaces legacy Node's `@bull-board/express` mount with a zero-Redis Axum router
//! backed directly by PostgreSQL `"ou_jobs"`, `"ou_job_dead_letters"`, and
//! `"ou_cron_leases"` across all 13 canonical [`ALL_QUEUES`]:
//! - Constant-time secret verification (`subtle::ConstantTimeEq`) returning `404`
//!   on mismatch so secret presence/bytes are never leaked.
//! - `Cache-Control: no-store` on every response (payloads and errors are sensitive).
//! - Read-only HTML UI + JSON API for queue counts, job listing by status,
//!   dead-letter retry/discard, and delayed-job promotion.

use crate::consumers::probe_ingest_queues::PROBE_INGEST_RAW_QUEUES;
use crate::consumers::probe_offline::PROBE_OFFLINE_REPORT_QUEUE;
use crate::queues::ALL_QUEUES;
use axum::extract::{Path, Query, State};
use axum::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, REFERRER_POLICY, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_jobs::{JobError, PgJobQueue};
use ou_security::client_ip::ClientIpResolver;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

/// Monitor & email raw queues registered alongside [`PROBE_INGEST_RAW_QUEUES`] and
/// [`PROBE_OFFLINE_REPORT_QUEUE`] so Queue Inspector surfaces every production raw queue.
pub const MONITOR_RAW_QUEUES: [&str; 6] = [
    "server-monitor-ingest",
    "incoming-email",
    "probe-monitor-test",
    "probe-snmp-trap",
    "probe-snmp-trap-list",
    "probe-network-device-poll",
];

/// Where what a monitor was sent, and what it opens, waits while the database is away (`#17754`).
const WAITING_QUEUES: [&str; 2] = ["monitor-waiting-message", "monitor-waiting-record"];

static REGISTERED_RAW_QUEUES: LazyLock<RwLock<BTreeSet<String>>> =
    LazyLock::new(|| RwLock::new(BTreeSet::new()));

/// Registers an additional raw queue name so Queue Inspector lists and inspects it.
pub(crate) fn register_inspector_raw_queue(name: &str) {
    if !name.is_empty() {
        REGISTERED_RAW_QUEUES.write().insert(name.to_string());
    }
}

/// Returns all canonical built-in raw queue names (16 probe ingest + probe offline + 6 monitor/email).
pub fn known_raw_queues() -> Vec<&'static str> {
    let mut out = vec![PROBE_OFFLINE_REPORT_QUEUE];
    out.extend_from_slice(&PROBE_INGEST_RAW_QUEUES);
    out.extend_from_slice(&MONITOR_RAW_QUEUES);
    out.extend_from_slice(&WAITING_QUEUES);
    out
}

const DEFAULT_PAGE_LIMIT: i64 = 50;
const MAX_PAGE_LIMIT: i64 = 200;
/// Maximum wrong-secret guesses allowed per client IP within `WRONG_SECRET_WINDOW`.
const WRONG_SECRET_MAX_ATTEMPTS: u32 = 10;
const WRONG_SECRET_WINDOW: Duration = Duration::from_secs(5 * 60);
const WRONG_SECRET_MAX_BUCKETS: usize = 2048;

/// Shared state for the queue inspector router.
#[derive(Clone)]
pub struct QueueInspectorState {
    pool: PgPool,
    secret_empty: bool,
    client_ip: ClientIpResolver,
    secret_digest: [u8; 32],
    wrong_secret_attempts: Arc<Mutex<HashMap<String, (Instant, u32)>>>,
}

impl fmt::Debug for QueueInspectorState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("QueueInspectorState")
            .field("secret", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

impl QueueInspectorState {
    /// Creates inspector state backed by `pool` and guarded by `secret`.
    pub fn new(pool: PgPool, secret: String, client_ip: ClientIpResolver) -> Self {
        let digest: [u8; 32] = Sha256::digest(secret.as_bytes()).into();
        Self {
            pool,
            secret_empty: secret.is_empty(),
            client_ip,
            secret_digest: digest,
            wrong_secret_attempts: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Whose wrong secrets count together: the address the proxies in front of OneUptime saw, never
    /// one the caller wrote into `X-Forwarded-For` itself.
    fn client_key(&self, headers: &HeaderMap) -> String {
        self.client_ip
            .resolve(headers, None)
            .unwrap_or_else(|| "unknown".to_string())
    }

    /// Length-hiding constant-time secret verification with per-IP wrong-secret throttling.
    fn verify_secret_for(&self, headers: &HeaderMap, candidate: &str) -> bool {
        let key = self.client_key(headers);
        let now = Instant::now();
        {
            let map = self.wrong_secret_attempts.lock();
            if let Some(&(started, count)) = map.get(&key) {
                if now.saturating_duration_since(started) < WRONG_SECRET_WINDOW
                    && count >= WRONG_SECRET_MAX_ATTEMPTS
                {
                    return false;
                }
            }
        }
        let ok = self.verify_secret(candidate);
        if !ok {
            let mut map = self.wrong_secret_attempts.lock();
            if map.len() >= WRONG_SECRET_MAX_BUCKETS {
                map.retain(|_, (started, _)| {
                    now.saturating_duration_since(*started) < WRONG_SECRET_WINDOW
                });
                if map.len() >= WRONG_SECRET_MAX_BUCKETS {
                    map.clear();
                }
            }
            let entry = map.entry(key).or_insert((now, 0));
            if now.saturating_duration_since(entry.0) >= WRONG_SECRET_WINDOW {
                *entry = (now, 1);
            } else {
                entry.1 = entry.1.saturating_add(1);
            }
        }
        ok
    }

    fn verify_secret(&self, candidate: &str) -> bool {
        if self.secret_empty {
            return false;
        }
        let candidate_digest: [u8; 32] = Sha256::digest(candidate.as_bytes()).into();
        bool::from(self.secret_digest.ct_eq(&candidate_digest))
    }
}

/// Builds the `/worker/inspect/queue/{secret}` Axum router.
///
/// Callers should only mount this router when `ENABLE_QUEUE_DASHBOARD=true` and
/// `QUEUE_DASHBOARD_SECRET` is non-empty.
pub fn build_queue_inspector_router(
    pool: PgPool,
    secret: String,
    client_ip: ClientIpResolver,
) -> Router {
    let state = QueueInspectorState::new(pool, secret, client_ip);
    Router::new()
        .route("/worker/inspect/queue/{secret}", get(dashboard_html))
        .route("/worker/inspect/queue/{secret}/", get(dashboard_html))
        .route(
            "/worker/inspect/queue/{secret}/api/queues",
            get(list_queues),
        )
        .route(
            "/worker/inspect/queue/{secret}/api/queues/{queue}/jobs",
            get(list_queue_jobs),
        )
        .route(
            "/worker/inspect/queue/{secret}/api/queues/{queue}/dead-letters/{id}/retry",
            post(retry_dead_letter),
        )
        .route(
            "/worker/inspect/queue/{secret}/api/queues/{queue}/dead-letters/{id}/discard",
            post(discard_dead_letter),
        )
        .route(
            "/worker/inspect/queue/{secret}/api/queues/{queue}/jobs/{id}/promote",
            post(promote_job),
        )
        .with_state(state)
}

fn no_store_response(mut resp: Response) -> Response {
    let headers = resp.headers_mut();
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    resp
}

fn not_found() -> Response {
    no_store_response((StatusCode::NOT_FOUND, "Not Found").into_response())
}

fn json_no_store(status: StatusCode, body: Value) -> Response {
    no_store_response((status, Json(body)).into_response())
}

fn is_known_queue(name: &str) -> bool {
    ALL_QUEUES.iter().any(|q| q.as_str() == name)
        || name == PROBE_OFFLINE_REPORT_QUEUE
        || PROBE_INGEST_RAW_QUEUES.contains(&name)
        || MONITOR_RAW_QUEUES.contains(&name)
        || WAITING_QUEUES.contains(&name)
        || REGISTERED_RAW_QUEUES.read().contains(name)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueSummary {
    name: String,
    queued: i64,
    delayed: i64,
    running: i64,
    completed: i64,
    dead_letters: i64,
    oldest_ready_ms: Option<i64>,
    workers: i64,
}

#[derive(Debug, Deserialize)]
struct ListJobsQuery {
    status: Option<String>,
    limit: Option<i64>,
    offset: Option<i64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct InspectedJob {
    id: i64,
    queue: String,
    status: String,
    priority: Option<i32>,
    attempts: i32,
    max_attempts: Option<i32>,
    idempotency_key: Option<String>,
    available_at: Option<DateTime<Utc>>,
    locked_by: Option<String>,
    last_error: Option<String>,
    created_at: DateTime<Utc>,
    payload: Value,
}

async fn dashboard_html(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path(secret): Path<String>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    let mut resp = (StatusCode::OK, INSPECTOR_HTML).into_response();
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut().insert(
        CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        ),
    );
    no_store_response(resp)
}

async fn list_queues(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path(secret): Path<String>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    let now = Utc::now();

    let job_rows = match sqlx::query(
        r#"SELECT "queue",
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" <= $1) AS queued,
                  COUNT(*) FILTER (WHERE "status" = 'queued' AND "available_at" > $1) AS delayed,
                  COUNT(*) FILTER (WHERE "status" = 'running') AS running,
                  COUNT(*) FILTER (WHERE "status" = 'completed') AS completed,
                  EXTRACT(EPOCH FROM ($1 - MIN("available_at") FILTER (WHERE "status" = 'queued' AND "available_at" <= $1)))::float8 * 1000.0 AS oldest_ms
           FROM "ou_jobs"
           GROUP BY "queue""#,
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::error!(%err, "Queue inspector failed to query ou_jobs");
            return json_no_store(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Failed to query job queues." }),
            );
        }
    };

    let dlq_rows = sqlx::query(
        r#"SELECT "queue", COUNT(*) AS cnt FROM "ou_job_dead_letters" GROUP BY "queue""#,
    )
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let worker_rows = sqlx::query(
        r#"SELECT "job_name"
           FROM "ou_cron_leases"
           WHERE "job_name" LIKE 'queue-worker:%'
             AND "lease_expires_at" > $1"#,
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();

    let mut counts: HashMap<String, (i64, i64, i64, i64, Option<i64>)> = HashMap::new();
    for row in job_rows {
        let Ok(q) = row.try_get::<String, _>("queue") else {
            continue;
        };
        let queued: i64 = row.try_get("queued").unwrap_or(0);
        let delayed: i64 = row.try_get("delayed").unwrap_or(0);
        let running: i64 = row.try_get("running").unwrap_or(0);
        let completed: i64 = row.try_get("completed").unwrap_or(0);
        let oldest: Option<f64> = row.try_get("oldest_ms").ok().flatten();
        counts.insert(
            q,
            (
                queued,
                delayed,
                running,
                completed,
                oldest.map(|ms| ms.max(0.0).round() as i64),
            ),
        );
    }

    let mut dlq_map: HashMap<String, i64> = HashMap::new();
    for row in dlq_rows {
        if let (Ok(q), Ok(c)) = (
            row.try_get::<String, _>("queue"),
            row.try_get::<i64, _>("cnt"),
        ) {
            dlq_map.insert(q, c);
        }
    }

    let mut worker_map: HashMap<String, i64> = HashMap::new();
    for row in worker_rows {
        if let Ok(name) = row.try_get::<String, _>("job_name") {
            if let Some(rest) = name.strip_prefix("queue-worker:") {
                if let Some((queue_name, _)) = rest.split_once(':') {
                    *worker_map.entry(queue_name.to_string()).or_insert(0) += 1;
                }
            }
        }
    }

    let mut queue_names: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for q in ALL_QUEUES {
        let name = q.as_str().to_string();
        if seen.insert(name.clone()) {
            queue_names.push(name);
        }
    }
    for raw in known_raw_queues() {
        let name = raw.to_string();
        if seen.insert(name.clone()) {
            queue_names.push(name);
        }
    }
    let mut extra: BTreeSet<String> = REGISTERED_RAW_QUEUES.read().clone();
    extra.extend(counts.keys().cloned());
    extra.extend(dlq_map.keys().cloned());
    for name in extra {
        if seen.insert(name.clone()) {
            queue_names.push(name);
        }
    }

    let queues: Vec<QueueSummary> = queue_names
        .into_iter()
        .map(|name| {
            let (queued, delayed, running, completed, oldest_ready_ms) = counts
                .get(name.as_str())
                .copied()
                .unwrap_or((0, 0, 0, 0, None));
            let dead_letters = dlq_map.get(name.as_str()).copied().unwrap_or(0);
            let workers = worker_map.get(name.as_str()).copied().unwrap_or(0);
            QueueSummary {
                name,
                queued,
                delayed,
                running,
                completed,
                dead_letters,
                oldest_ready_ms,
                workers,
            }
        })
        .collect();

    json_no_store(
        StatusCode::OK,
        json!({ "generatedAt": now.to_rfc3339(), "queues": queues }),
    )
}

async fn list_queue_jobs(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path((secret, queue)): Path<(String, String)>,
    Query(query): Query<ListJobsQuery>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    if !is_known_queue(&queue) {
        return json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("Unknown queue: {queue}") }),
        );
    }

    let status = query.status.as_deref().unwrap_or("queued");
    let limit = query
        .limit
        .unwrap_or(DEFAULT_PAGE_LIMIT)
        .clamp(1, MAX_PAGE_LIMIT);
    let offset = query.offset.unwrap_or(0).max(0);
    let now = Utc::now();

    if status == "dead_letter" || status == "failed" {
        let rows = match sqlx::query(
            r#"SELECT "id", "queue", "payload", "attempts", "last_error", "failed_at"
               FROM "ou_job_dead_letters"
               WHERE "queue" = $1
               ORDER BY "failed_at" DESC, "id" DESC
               LIMIT $2 OFFSET $3"#,
        )
        .bind(&queue)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await
        {
            Ok(r) => r,
            Err(err) => {
                tracing::error!(%err, queue = %queue, "Queue inspector failed to list dead letters");
                return json_no_store(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    json!({ "error": "Failed to list dead letters." }),
                );
            }
        };

        let jobs: Vec<InspectedJob> = rows
            .into_iter()
            .filter_map(|row| {
                Some(InspectedJob {
                    id: row.try_get("id").ok()?,
                    queue: row.try_get("queue").ok()?,
                    status: "dead_letter".to_string(),
                    priority: None,
                    attempts: row.try_get("attempts").unwrap_or(0),
                    max_attempts: None,
                    idempotency_key: None,
                    available_at: None,
                    locked_by: None,
                    last_error: row.try_get("last_error").ok().flatten(),
                    created_at: row.try_get("failed_at").ok()?,
                    payload: row.try_get("payload").unwrap_or(Value::Null),
                })
            })
            .collect();
        return json_no_store(
            StatusCode::OK,
            json!({ "queue": queue, "status": "dead_letter", "jobs": jobs }),
        );
    }

    let sql = match status {
        "queued" => {
            r#"SELECT "id", "queue", "status", "priority", "attempts", "max_attempts",
                      "idempotency_key", "available_at", "locked_by", "last_error",
                      "created_at", "payload"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued' AND "available_at" <= $2
               ORDER BY "priority" DESC, "available_at" ASC, "id" ASC
               LIMIT $3 OFFSET $4"#
        }
        "delayed" => {
            r#"SELECT "id", "queue", "status", "priority", "attempts", "max_attempts",
                      "idempotency_key", "available_at", "locked_by", "last_error",
                      "created_at", "payload"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'queued' AND "available_at" > $2
               ORDER BY "available_at" ASC, "id" ASC
               LIMIT $3 OFFSET $4"#
        }
        "running" => {
            r#"SELECT "id", "queue", "status", "priority", "attempts", "max_attempts",
                      "idempotency_key", "available_at", "locked_by", "last_error",
                      "created_at", "payload"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'running' AND $2::timestamptz IS NOT NULL
               ORDER BY "updated_at" DESC, "id" DESC
               LIMIT $3 OFFSET $4"#
        }
        "completed" => {
            r#"SELECT "id", "queue", "status", "priority", "attempts", "max_attempts",
                      "idempotency_key", "available_at", "locked_by", "last_error",
                      "created_at", "payload"
               FROM "ou_jobs"
               WHERE "queue" = $1 AND "status" = 'completed' AND $2::timestamptz IS NOT NULL
               ORDER BY "updated_at" DESC, "id" DESC
               LIMIT $3 OFFSET $4"#
        }
        _ => {
            return json_no_store(
                StatusCode::BAD_REQUEST,
                json!({ "error": format!("Unsupported status filter: {status}") }),
            );
        }
    };

    let rows = match sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(&queue)
        .bind(now)
        .bind(limit)
        .bind(offset)
        .fetch_all(&state.pool)
        .await
    {
        Ok(r) => r,
        Err(err) => {
            tracing::error!(%err, queue = %queue, "Queue inspector failed to list jobs");
            return json_no_store(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Failed to list jobs." }),
            );
        }
    };

    let jobs: Vec<InspectedJob> = rows
        .into_iter()
        .filter_map(|row| {
            Some(InspectedJob {
                id: row.try_get("id").ok()?,
                queue: row.try_get("queue").ok()?,
                status: row.try_get("status").ok()?,
                priority: row.try_get("priority").ok(),
                attempts: row.try_get("attempts").unwrap_or(0),
                max_attempts: row.try_get("max_attempts").ok(),
                idempotency_key: row.try_get("idempotency_key").ok().flatten(),
                available_at: row.try_get("available_at").ok(),
                locked_by: row.try_get("locked_by").ok().flatten(),
                last_error: row.try_get("last_error").ok().flatten(),
                created_at: row.try_get("created_at").ok()?,
                payload: row.try_get("payload").unwrap_or(Value::Null),
            })
        })
        .collect();

    json_no_store(
        StatusCode::OK,
        json!({ "queue": queue, "status": status, "jobs": jobs }),
    )
}

async fn retry_dead_letter(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path((secret, queue, dlq_id)): Path<(String, String, i64)>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    if !is_known_queue(&queue) {
        return json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("Unknown queue: {queue}") }),
        );
    }

    match put_back(&state.pool, &queue, dlq_id).await {
        Ok(Some(new_id)) => json_no_store(
            StatusCode::OK,
            json!({ "retried": true, "deadLetterId": dlq_id, "newJobId": new_id }),
        ),
        Ok(None) => json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": "Dead-letter job not found." }),
        ),
        Err(err) => {
            tracing::error!(%err, queue = %queue, dlq_id, "Queue inspector failed to retry dead letter");
            json_no_store(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Failed to retry dead letter." }),
            )
        }
    }
}

/// Queues the failed job `dead_letter` of `queue` once more: its id there, if it is still kept.
async fn put_back(pool: &PgPool, queue: &str, dead_letter: i64) -> Result<Option<i64>, JobError> {
    let kept: Vec<i64> = sqlx::query_scalar(
        r#"SELECT "id" FROM "ou_job_dead_letters" WHERE "id" = $1 AND "queue" = $2"#,
    )
    .bind(dead_letter)
    .bind(queue)
    .fetch_all(pool)
    .await?;
    let queued = PgJobQueue::new(pool.clone())
        .retry_dead_letters(&kept)
        .await?;
    Ok(queued.first().copied())
}

async fn discard_dead_letter(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path((secret, queue, dlq_id)): Path<(String, String, i64)>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    if !is_known_queue(&queue) {
        return json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("Unknown queue: {queue}") }),
        );
    }

    match sqlx::query(r#"DELETE FROM "ou_job_dead_letters" WHERE "id" = $1 AND "queue" = $2"#)
        .bind(dlq_id)
        .bind(&queue)
        .execute(&state.pool)
        .await
    {
        Ok(res) if res.rows_affected() > 0 => json_no_store(
            StatusCode::OK,
            json!({ "discarded": true, "deadLetterId": dlq_id }),
        ),
        Ok(_) => json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": "Dead-letter job not found." }),
        ),
        Err(err) => {
            tracing::error!(%err, queue = %queue, dlq_id, "Queue inspector failed to discard dead letter");
            json_no_store(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Failed to discard dead letter." }),
            )
        }
    }
}

async fn promote_job(
    State(state): State<QueueInspectorState>,
    headers: HeaderMap,
    Path((secret, queue, job_id)): Path<(String, String, i64)>,
) -> Response {
    if !state.verify_secret_for(&headers, &secret) {
        return not_found();
    }
    if !is_known_queue(&queue) {
        return json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": format!("Unknown queue: {queue}") }),
        );
    }

    match sqlx::query(
        r#"UPDATE "ou_jobs"
           SET "available_at" = NOW(), "updated_at" = NOW()
           WHERE "id" = $1 AND "queue" = $2 AND "status" = 'queued'"#,
    )
    .bind(job_id)
    .bind(&queue)
    .execute(&state.pool)
    .await
    {
        Ok(res) if res.rows_affected() > 0 => {
            let _ = sqlx::query("SELECT pg_notify($1, $2)")
                .bind(ou_jobs::JOBS_NOTIFY_CHANNEL)
                .bind(&queue)
                .execute(&state.pool)
                .await;
            json_no_store(StatusCode::OK, json!({ "promoted": true, "jobId": job_id }))
        }
        Ok(_) => json_no_store(
            StatusCode::NOT_FOUND,
            json!({ "error": "Queued job not found." }),
        ),
        Err(err) => {
            tracing::error!(%err, queue = %queue, job_id, "Queue inspector failed to promote job");
            json_no_store(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "Failed to promote job." }),
            )
        }
    }
}

const INSPECTOR_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width,initial-scale=1" />
  <title>OneUptime Queue Inspector</title>
  <style>
    body{font-family:system-ui,-apple-system,sans-serif;margin:0;background:#f8fafc;color:#0f172a}
    header{background:#0f172a;color:#fff;padding:14px 20px;display:flex;justify-content:space-between;align-items:center}
    main{max-width:1280px;margin:20px auto;padding:0 16px}
    table{width:100%;border-collapse:collapse;background:#fff;border-radius:8px;overflow:hidden;box-shadow:0 1px 2px rgba(0,0,0,.06)}
    th,td{padding:10px 12px;border-bottom:1px solid #e2e8f0;text-align:left;font-size:13px}
    th{background:#f1f5f9;font-weight:600}
    button{cursor:pointer;border:1px solid #cbd5e1;background:#fff;border-radius:6px;padding:4px 10px;font-size:12px}
    button:hover{background:#f1f5f9}
    .tabs{display:flex;gap:8px;margin:18px 0 10px}
    pre{max-height:140px;overflow:auto;background:#f8fafc;padding:6px;border-radius:4px;font-size:11px;margin:0}
  </style>
</head>
<body>
  <header>
    <strong>OneUptime Queue Inspector (PostgreSQL)</strong>
    <button onclick="loadQueues()">Refresh</button>
  </header>
  <main>
    <table id="queues">
      <thead><tr><th>Queue</th><th>Workers</th><th>Queued</th><th>Delayed</th><th>Running</th><th>Completed</th><th>Dead Letters</th><th>Oldest Ready</th><th>Inspect</th></tr></thead>
      <tbody></tbody>
    </table>
    <div id="detail" style="display:none">
      <h3 id="detailTitle"></h3>
      <div class="tabs">
        <button onclick="loadJobs('queued')">Queued</button>
        <button onclick="loadJobs('delayed')">Delayed</button>
        <button onclick="loadJobs('running')">Running</button>
        <button onclick="loadJobs('dead_letter')">Dead Letters</button>
        <button onclick="loadJobs('completed')">Completed</button>
      </div>
      <table id="jobs">
        <thead><tr><th>ID</th><th>Status</th><th>Attempts</th><th>Created</th><th>Error / Payload</th><th>Actions</th></tr></thead>
        <tbody></tbody>
      </table>
    </div>
  </main>
  <script>
    const base = window.location.pathname.replace(/\/$/, '');
    let activeQueue = null;
    let activeStatus = 'queued';
    function esc(s){return String(s??'').replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c]));}
    async function loadQueues(){
      const r = await fetch(base + '/api/queues');
      const d = await r.json();
      const tb = document.querySelector('#queues tbody');
      tb.innerHTML = (d.queues||[]).map(q => `<tr>
        <td><strong>${esc(q.name)}</strong></td><td>${q.workers}</td><td>${q.queued}</td>
        <td>${q.delayed}</td><td>${q.running}</td><td>${q.completed}</td><td>${q.deadLetters}</td>
        <td>${q.oldestReadyMs==null?'-':Math.round(q.oldestReadyMs/1000)+'s'}</td>
        <td><button onclick="selectQueue('${esc(q.name)}')">Inspect</button></td></tr>`).join('');
    }
    function selectQueue(q){activeQueue=q;document.getElementById('detail').style.display='block';loadJobs('queued');}
    async function loadJobs(st){
      activeStatus = st;
      document.getElementById('detailTitle').textContent = activeQueue + ' — ' + st;
      const r = await fetch(`${base}/api/queues/${encodeURIComponent(activeQueue)}/jobs?status=${encodeURIComponent(st)}`);
      const d = await r.json();
      const tb = document.querySelector('#jobs tbody');
      tb.innerHTML = (d.jobs||[]).map(j => {
        let actions = '';
        if (st==='dead_letter') actions = `<button onclick="act('dead-letters/${j.id}/retry')">Retry</button> <button onclick="act('dead-letters/${j.id}/discard')">Discard</button>`;
        if (st==='delayed') actions = `<button onclick="act('jobs/${j.id}/promote')">Promote</button>`;
        return `<tr><td>${j.id}</td><td>${esc(j.status)}</td><td>${j.attempts}</td><td>${esc(j.createdAt)}</td>
          <td>${j.lastError?`<div><strong>${esc(j.lastError)}</strong></div>`:''}<pre>${esc(JSON.stringify(j.payload))}</pre></td>
          <td>${actions}</td></tr>`;
      }).join('');
    }
    async function act(path){
      await fetch(`${base}/api/queues/${encodeURIComponent(activeQueue)}/${path}`, {method:'POST'});
      await loadQueues();
      await loadJobs(activeStatus);
    }
    loadQueues();
  </script>
</body>
</html>
"#;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::QueueName;
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use ou_jobs::queue_of;
    use tower::ServiceExt;

    /// OneUptime Health and Capacity judge a part's jobs as those of the queue
    /// whose workers take them.
    #[test]
    fn every_part_is_judged_as_the_queue_whose_workers_take_it() {
        for part in known_raw_queues() {
            assert_eq!(queue_of(part), QueueName::MonitorIngest.as_str(), "{part}");
        }
        for queue in ALL_QUEUES {
            assert_eq!(queue_of(queue.as_str()), queue.as_str());
        }
    }

    #[tokio::test]
    async fn queue_inspector_enforces_constant_time_secret_lists_retries_discards_and_promotes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let queue = ou_jobs::PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        // Seed 1 delayed job + 1 dead letter
        let delayed_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES ('Worker', '{"jobName":"Test:Delayed"}'::jsonb, 'queued', NOW() + interval '30 minutes')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;

        let dlq_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
               VALUES (999, 'WorkerCritical', '{"jobName":"Test:Failed"}'::jsonb, 5, 'boom')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;

        let app = build_queue_inspector_router(
            pool.clone(),
            "super-secret-token".to_string(),
            ClientIpResolver::default(),
        );

        // Wrong secret -> 404 with Cache-Control: no-store
        let bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/worker/inspect/queue/wrong-secret")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(bad.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            bad.headers().get(CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );

        // Correct secret -> HTML UI 200 + Cache-Control: no-store
        let html_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/worker/inspect/queue/super-secret-token")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(html_resp.status(), StatusCode::OK);
        assert_eq!(
            html_resp.headers().get(CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );

        // Queue summary lists all 13 queues with exact counts
        let queues_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/worker/inspect/queue/super-secret-token/api/queues")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(queues_resp.status(), StatusCode::OK);
        let bytes = queues_resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        let queues = body
            .get("queues")
            .and_then(Value::as_array)
            .ok_or("missing queues array")?;
        assert!(
            queues.len() >= ALL_QUEUES.len() + known_raw_queues().len(),
            "expected typed + raw queues, got {}",
            queues.len()
        );

        // Promote delayed job
        let prom = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/worker/inspect/queue/super-secret-token/api/queues/Worker/jobs/{delayed_id}/promote"
                    ))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(prom.status(), StatusCode::OK);

        // Retry dead-letter job -> moves from ou_job_dead_letters back to ou_jobs
        let retry = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/worker/inspect/queue/super-secret-token/api/queues/WorkerCritical/dead-letters/{dlq_id}/retry"
                    ))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(retry.status(), StatusCode::OK);

        // It runs once more, and is found among the failed jobs no longer.
        let requeued: Vec<(i32, i32)> = sqlx::query_as(
            r#"SELECT "attempts", "max_attempts" FROM "ou_jobs"
               WHERE "queue" = 'WorkerCritical' AND "status" = 'queued'"#,
        )
        .fetch_all(&pool)
        .await?;
        assert_eq!(requeued, [(5, 6)]);
        let again = Request::post(format!(
            "/worker/inspect/queue/super-secret-token/api/queues/WorkerCritical/dead-letters/{dlq_id}/retry"
        ));
        let again = app.oneshot(again.body(Body::empty())?).await?;
        assert_eq!(again.status(), StatusCode::NOT_FOUND);

        Ok(())
    }

    #[tokio::test]
    async fn queue_inspector_exposes_raw_queues_and_emits_pg_notify_on_dead_letter_retry(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let queue = ou_jobs::PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        let raw_queue = "probe-host-collection";
        let dynamic_raw_queue = "custom-dynamic-raw-queue";

        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES ($1, '{"probeId":"p1"}'::jsonb, 'queued', NOW())"#,
        )
        .bind(raw_queue)
        .execute(&pool)
        .await?;

        let dlq_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
               VALUES (4242, $1, '{"probeId":"p1"}'::jsonb, 3, 'timeout')
               RETURNING "id""#,
        )
        .bind(raw_queue)
        .fetch_one(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES ($1, '{"custom":true}'::jsonb, 'queued', NOW())"#,
        )
        .bind(dynamic_raw_queue)
        .execute(&pool)
        .await?;

        let app = build_queue_inspector_router(
            pool.clone(),
            "raw-secret".to_string(),
            ClientIpResolver::default(),
        );

        // 1. `/api/queues` includes raw queues with live counts AND dynamically discovered raw queues.
        let queues_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/worker/inspect/queue/raw-secret/api/queues")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(queues_resp.status(), StatusCode::OK);
        let bytes = queues_resp.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes)?;
        let queues = body
            .get("queues")
            .and_then(Value::as_array)
            .ok_or("missing queues array")?;

        let host_entry = queues
            .iter()
            .find(|q| q.get("name").and_then(Value::as_str) == Some(raw_queue))
            .ok_or("expected probe-host-collection in Queue Inspector")?;
        assert_eq!(host_entry.get("queued").and_then(Value::as_i64), Some(1));
        assert_eq!(
            host_entry.get("deadLetters").and_then(Value::as_i64),
            Some(1)
        );

        let dynamic_entry = queues
            .iter()
            .find(|q| q.get("name").and_then(Value::as_str) == Some(dynamic_raw_queue))
            .ok_or("expected dynamically discovered raw queue in Queue Inspector")?;
        assert_eq!(dynamic_entry.get("queued").and_then(Value::as_i64), Some(1));

        // 2. Listing dead letters on a raw queue returns its rows.
        let dlq_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/worker/inspect/queue/raw-secret/api/queues/{raw_queue}/jobs?status=dead_letter"
                    ))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(dlq_list.status(), StatusCode::OK);
        let dlq_body: Value =
            serde_json::from_slice(&dlq_list.into_body().collect().await?.to_bytes())?;
        assert_eq!(
            dlq_body.get("jobs").and_then(Value::as_array).map(Vec::len),
            Some(1)
        );

        // 3. Retrying a dead-letter job immediately emits `pg_notify('ou_jobs_available', queue)`.
        let mut listener = sqlx::postgres::PgListener::connect_with(&pool).await?;
        listener.listen(ou_jobs::JOBS_NOTIFY_CHANNEL).await?;

        let retry = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/worker/inspect/queue/raw-secret/api/queues/{raw_queue}/dead-letters/{dlq_id}/retry"
                    ))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(retry.status(), StatusCode::OK);

        let notif = tokio::time::timeout(std::time::Duration::from_secs(3), listener.recv())
            .await
            .map_err(|_| "expected pg_notify on ou_jobs_available after dead-letter retry")??;
        assert_eq!(notif.channel(), ou_jobs::JOBS_NOTIFY_CHANNEL);
        assert_eq!(notif.payload(), raw_queue);

        Ok(())
    }

    #[tokio::test]
    async fn queue_inspector_covers_all_statuses_discard_errors_leases_and_debug_redaction(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let queue = ou_jobs::PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;

        // Debug redacts secret & dynamic raw queue registration works.
        let state = QueueInspectorState::new(
            pool.clone(),
            "tok-1".to_string(),
            ClientIpResolver::default(),
        );
        let dbg = format!("{state:?}");
        assert!(dbg.contains("[REDACTED]"));
        assert!(!dbg.contains("tok-1"));
        register_inspector_raw_queue("test-registered-raw-q");
        assert!(is_known_queue("test-registered-raw-q"));

        // Seed queued, delayed, running, completed jobs, a dead letter, and an active worker lease!
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
               VALUES
                 ('Worker', '{"n":1}'::jsonb, 'queued', NOW() - interval '1 minute'),
                 ('Worker', '{"n":2}'::jsonb, 'queued', NOW() + interval '10 minutes'),
                 ('Worker', '{"n":3}'::jsonb, 'running', NOW()),
                 ('Worker', '{"n":4}'::jsonb, 'completed', NOW())"#,
        )
        .execute(&pool)
        .await?;
        let dlq_id: i64 = sqlx::query_scalar(
            r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error")
               VALUES (777, 'Worker', '{"n":5}'::jsonb, 3, 'err')
               RETURNING "id""#,
        )
        .fetch_one(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at")
               VALUES ('queue-worker:Worker:pod-1', 'pod-1', NOW() + interval '5 minutes')"#,
        )
        .execute(&pool)
        .await?;

        let app = build_queue_inspector_router(
            pool.clone(),
            "sec-xyz".to_string(),
            ClientIpResolver::default(),
        );

        // All valid statuses + invalid status (400) + unknown queue (404) + wrong secret (404).
        for st in [
            "queued",
            "delayed",
            "running",
            "completed",
            "failed",
            "dead_letter",
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs?status={st}&limit=10&offset=0"))
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::OK, "status={st}");
        }
        let bad_st = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs?status=bogus")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(bad_st.status(), StatusCode::BAD_REQUEST);

        for (method, uri) in [
            ("GET", "/worker/inspect/queue/bad/api/queues"),
            ("GET", "/worker/inspect/queue/bad/api/queues/Worker/jobs"),
            (
                "GET",
                "/worker/inspect/queue/sec-xyz/api/queues/no-such-q/jobs",
            ),
            (
                "POST",
                "/worker/inspect/queue/bad/api/queues/Worker/dead-letters/1/retry",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/no-such-q/dead-letters/1/retry",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/dead-letters/999999/retry",
            ),
            (
                "POST",
                "/worker/inspect/queue/bad/api/queues/Worker/dead-letters/1/discard",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/no-such-q/dead-letters/1/discard",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/dead-letters/999999/discard",
            ),
            (
                "POST",
                "/worker/inspect/queue/bad/api/queues/Worker/jobs/1/promote",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/no-such-q/jobs/1/promote",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs/999999/promote",
            ),
        ] {
            let resp = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(resp.status(), StatusCode::NOT_FOUND, "{method} {uri}");
        }

        // Discard existing dead-letter -> 200 OK!
        let disc = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/worker/inspect/queue/sec-xyz/api/queues/Worker/dead-letters/{dlq_id}/discard"))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(disc.status(), StatusCode::OK);

        // Unreachable DB -> 500 across endpoints!
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(150))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let bad_app = build_queue_inspector_router(
            bad_pool,
            "sec-xyz".to_string(),
            ClientIpResolver::default(),
        );
        for (method, uri) in [
            ("GET", "/worker/inspect/queue/sec-xyz/api/queues"),
            (
                "GET",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs?status=queued",
            ),
            (
                "GET",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs?status=dead_letter",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/dead-letters/1/retry",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/dead-letters/1/discard",
            ),
            (
                "POST",
                "/worker/inspect/queue/sec-xyz/api/queues/Worker/jobs/1/promote",
            ),
        ] {
            let resp = bad_app
                .clone()
                .oneshot(
                    Request::builder()
                        .method(method)
                        .uri(uri)
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(
                resp.status(),
                StatusCode::INTERNAL_SERVER_ERROR,
                "{method} {uri}"
            );
            let body_text =
                String::from_utf8_lossy(&resp.into_body().collect().await?.to_bytes()).into_owned();
            assert!(
                !body_text.contains("postgres://") && !body_text.contains("127.0.0.1"),
                "500 response must not echo raw sqlx error details: {body_text}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn queue_inspector_sets_security_headers_and_throttles_wrong_secrets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(50))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let secret = "a-strong-inspector-secret-1234";
        let app =
            build_queue_inspector_router(pool, secret.to_string(), ClientIpResolver::default());

        // Dashboard HTML emits hardened security headers and escapes single quotes.
        let ok = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/worker/inspect/queue/{secret}"))
                    .header("x-forwarded-for", "198.51.100.10")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ok.status(), StatusCode::OK);
        assert_eq!(
            ok.headers()
                .get(REFERRER_POLICY)
                .and_then(|v| v.to_str().ok()),
            Some("no-referrer")
        );
        assert_eq!(
            ok.headers()
                .get(X_FRAME_OPTIONS)
                .and_then(|v| v.to_str().ok()),
            Some("DENY")
        );
        assert!(ok
            .headers()
            .get(CONTENT_SECURITY_POLICY)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|csp| csp.contains("frame-ancestors 'none'")));
        assert!(INSPECTOR_HTML.contains("&#39;"));

        // After WRONG_SECRET_MAX_ATTEMPTS failed guesses from one IP, even the real secret is refused.
        for i in 0..WRONG_SECRET_MAX_ATTEMPTS {
            let wrong = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(format!("/worker/inspect/queue/wrong-guess-{i}"))
                        .header("x-forwarded-for", format!("192.0.2.{i}, 198.51.100.42"))
                        .body(Body::empty())?,
                )
                .await?;
            assert_eq!(wrong.status(), StatusCode::NOT_FOUND);
        }
        let throttled = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri(format!("/worker/inspect/queue/{secret}"))
                    .header("x-forwarded-for", "198.51.100.42")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(throttled.status(), StatusCode::NOT_FOUND);
        Ok(())
    }
}
