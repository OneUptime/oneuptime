//! `SelfHeartbeat:Send` (`Common/Server/Utils/InstanceHealth/SelfHeartbeat.ts` &
//! `Packages/Common/Types/InstallationHealth/SelfHeartbeatHealth.ts`):
//! pings an external monitor (`SELF_HEARTBEAT_URL`) every minute once all
//! datastores and critical background queues (`WorkerCritical`,
//! `WorkerNotifications`, `Worker`) are confirmed live, and caches the last
//! attempt under `"self-heartbeat-last-attempt"` for OneUptime Health and
//! `/api/admin/self-monitoring`.
//!
//! `SELF_HEARTBEAT_SECRET` goes with each of them as `Authorization: Bearer`, for a monitor that
//! requires a secret: a OneUptime project's (#16330), or any service's that takes a bearer token.
//!
//! Security invariant: `SELF_HEARTBEAT_URL` typically embeds an external
//! monitor secret token. Never log it, return it from an API, or leave it in
//! cached error strings — only the host name may appear. `SELF_HEARTBEAT_SECRET`
//! is sent to the address that is set and to no other, and appears nowhere else.

use crate::executors::support::ExecutorDeps;
use crate::queues::QueueName;
use chrono::{DateTime, Utc};
use ou_http_kit::MeasuredRequestExt;
use ou_jobs::{PgJobQueue, QueueLivenessSnapshot, OVERDUE_SCHEDULED_JOB_AFTER};
use reqwest::header::{HeaderValue, AUTHORIZATION};
use reqwest::redirect;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::time::Duration;
use url::Url;

/// Cache key shared with `ou-admin` (`GlobalCache.formatKey("self-heartbeat", "last-attempt")`).
pub const SELF_HEARTBEAT_CACHE_KEY: &str = "self-heartbeat-last-attempt";

/// Retention window for the last recorded heartbeat attempt (7 days).
pub const SELF_HEARTBEAT_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// HTTP timeout for posting to `SELF_HEARTBEAT_URL` (15 seconds).
pub const SELF_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(15);

/// Timeout applied to each datastore and queue-liveness readiness check (5 seconds).
pub const DATASTORE_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// Maximum character length kept for a scrubbed transport error message.
pub const MAX_HEARTBEAT_ERROR_CHARS: usize = 200;

/// Error recorded when `SELF_HEARTBEAT_URL` is configured but not an `http`/`https` URL.
pub const INVALID_HEARTBEAT_URL_ERROR: &str = "SELF_HEARTBEAT_URL is not an http or https URL.";

/// Queues that must have live workers (and for `WorkerCritical`, no >5m overdue
/// scheduled jobs) before sending the outside heartbeat.
pub const SELF_HEARTBEAT_QUEUES: [QueueName; 3] = [
    QueueName::WorkerCritical,
    QueueName::WorkerNotifications,
    QueueName::Worker,
];

/// Cached record of the latest attempt to call `SELF_HEARTBEAT_URL`
/// (`SelfHeartbeatHealth.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelfHeartbeatAttempt {
    /// RFC 3339 timestamp when the attempt ran.
    pub at: String,
    /// HTTP status code returned by the remote monitor, if it answered.
    pub status_code: Option<u16>,
    /// Scrubbed transport/configuration error when no HTTP response arrived.
    pub error: Option<String>,
}

/// Extracts `host[:port]` from an `http` or `https` heartbeat URL, returning
/// `None` for any other scheme or malformed URL.
pub fn parse_heartbeat_host(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    match parsed.port() {
        Some(port) => Some(format!("{host}:{port}")),
        None => Some(host.to_string()),
    }
}

/// What carries `secret` with a heartbeat; `None` when no header can hold it.
fn bearer_of(secret: &str) -> Option<HeaderValue> {
    let mut value = HeaderValue::from_str(&format!("Bearer {secret}")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

/// How a heartbeat to `url` follows redirects. One that carries a secret takes it to no other
/// address: a redirect there is the answer it got, which OneUptime Health shows.
fn redirects_of(url: &str, has_secret: bool) -> redirect::Policy {
    let Some(origin) = Url::parse(url)
        .ok()
        .filter(|_| has_secret)
        .map(|url| url.origin())
    else {
        return redirect::Policy::default();
    };
    redirect::Policy::custom(move |attempt| {
        if attempt.url().origin() == origin {
            redirect::Policy::default().redirect(attempt)
        } else {
            attempt.stop()
        }
    })
}

/// Returns `true` when the outside monitor answered with a 2xx status code.
pub fn is_heartbeat_taken(attempt: &SelfHeartbeatAttempt) -> bool {
    attempt
        .status_code
        .is_some_and(|code| (200..300).contains(&code))
}

/// Scrubs the secret heartbeat URL (and its path/query secret) out of an error
/// string and caps the output at [`MAX_HEARTBEAT_ERROR_CHARS`].
pub fn scrub_secret_url(message: &str, raw_url: &str, host: Option<&str>) -> String {
    let replacement = host.unwrap_or("the heartbeat URL");
    let trimmed_url = raw_url.trim();
    let mut cleaned = message.replace(raw_url, replacement);
    if !trimmed_url.is_empty() && trimmed_url != raw_url {
        cleaned = cleaned.replace(trimmed_url, replacement);
    }
    if let Ok(parsed) = Url::parse(trimmed_url) {
        let path_and_query = match parsed.query() {
            Some(q) => format!("{}?{q}", parsed.path()),
            None => parsed.path().to_string(),
        };
        if path_and_query.len() > 1 {
            cleaned = cleaned.replace(&path_and_query, "/<redacted>");
        }
        if parsed.path().len() > 1 {
            cleaned = cleaned.replace(parsed.path(), "/<redacted>");
        }
        if let Some(q) = parsed.query() {
            if !q.is_empty() {
                cleaned = cleaned.replace(q, "<redacted>");
            }
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.chars().count() <= MAX_HEARTBEAT_ERROR_CHARS {
        trimmed.to_string()
    } else {
        trimmed.chars().take(MAX_HEARTBEAT_ERROR_CHARS).collect()
    }
}

/// Evaluates queue liveness for [`SELF_HEARTBEAT_QUEUES`].
///
/// Returns `Some(reason)` when the heartbeat must be held back:
/// - Any of `WorkerCritical`, `WorkerNotifications`, or `Worker` has `workers == Some(0)`
///   (`None` / unknown does not hold back);
/// - `WorkerCritical` has `overdue > 0` scheduled jobs more than 5 minutes late
///   (overdue jobs on `WorkerNotifications` or `Worker` do not hold back).
pub fn evaluate_queues_hold_back(liveness: &[QueueLivenessSnapshot]) -> Option<String> {
    let mut without_workers: Vec<&'static str> = Vec::new();
    let mut critical_overdue: u64 = 0;

    for queue in SELF_HEARTBEAT_QUEUES {
        let name = queue.as_str();
        if let Some(snap) = liveness.iter().find(|item| item.queue == name) {
            if snap.workers == Some(0) {
                without_workers.push(name);
            }
            if queue == QueueName::WorkerCritical {
                critical_overdue = snap.overdue.unwrap_or(0);
            }
        }
    }

    if !without_workers.is_empty() {
        return Some(format!(
            "no server takes jobs from {}",
            without_workers.join(", ")
        ));
    }

    if critical_overdue > 0 {
        let noun = if critical_overdue == 1 {
            "scheduled job"
        } else {
            "scheduled jobs"
        };
        let verb = if critical_overdue == 1 { "is" } else { "are" };
        return Some(format!(
            "{critical_overdue} {noun} of the WorkerCritical queue {verb} more than five minutes late"
        ));
    }

    None
}

async fn check_datastores_hold_back(deps: &ExecutorDeps) -> Option<String> {
    let pg_check = tokio::time::timeout(
        DATASTORE_CHECK_TIMEOUT,
        sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&deps.pool),
    )
    .await;
    match pg_check {
        Ok(Ok(_)) => {}
        Ok(Err(err)) => return Some(format!("PostgreSQL is not reachable ({err})")),
        Err(_) => return Some("PostgreSQL check timed out".to_string()),
    }

    if let Some(ch) = deps.clickhouse.as_ref() {
        let ch_check = tokio::time::timeout(DATASTORE_CHECK_TIMEOUT, ch.ping()).await;
        match ch_check {
            Ok(Ok(())) => {}
            Ok(Err(err)) => return Some(format!("ClickHouse is not reachable ({err})")),
            Err(_) => return Some("ClickHouse check timed out".to_string()),
        }
    }

    if let Some(valkey) = deps.valkey.as_ref() {
        let vk_check = tokio::time::timeout(
            DATASTORE_CHECK_TIMEOUT,
            ou_cache::CacheBackend::get(valkey.as_ref(), SELF_HEARTBEAT_CACHE_KEY),
        )
        .await;
        match vk_check {
            Ok(Ok(_)) => {}
            Ok(Err(err)) => return Some(format!("Valkey is not reachable ({err})")),
            Err(_) => return Some("Valkey check timed out".to_string()),
        }
    }

    None
}

async fn record_attempt(deps: &ExecutorDeps, attempt: &SelfHeartbeatAttempt, host: Option<&str>) {
    let Ok(serialized) = serde_json::to_string(attempt) else {
        return;
    };
    if let Err(err) = deps
        .cache
        .set(SELF_HEARTBEAT_CACHE_KEY, serialized, SELF_HEARTBEAT_TTL)
        .await
    {
        tracing::warn!(
            "Could not cache self-heartbeat attempt for {}: {err}",
            host.unwrap_or("unparsed URL")
        );
    }
}

/// Runs one `SelfHeartbeat:Send` tick against `deps`.
///
/// Returns:
/// - `None` if `SELF_HEARTBEAT_URL` is unset/empty, or if a datastore/queue
///   hold-back prevented calling the URL;
/// - `Some(attempt)` when an attempt was recorded (invalid URL, HTTP status, or
///   transport failure).
pub async fn send_self_heartbeat(
    deps: &ExecutorDeps,
    now: DateTime<Utc>,
) -> Option<SelfHeartbeatAttempt> {
    let raw_url = deps.env.get_non_empty("SELF_HEARTBEAT_URL")?;
    let trimmed_url = raw_url.trim();
    if trimmed_url.is_empty() {
        return None;
    }

    let at = now.to_rfc3339();
    let Some(host) = parse_heartbeat_host(trimmed_url) else {
        tracing::warn!("SelfHeartbeat:Send refused malformed SELF_HEARTBEAT_URL");
        let attempt = SelfHeartbeatAttempt {
            at,
            status_code: None,
            error: Some(INVALID_HEARTBEAT_URL_ERROR.to_string()),
        };
        record_attempt(deps, &attempt, None).await;
        return Some(attempt);
    };

    if let Some(reason) = check_datastores_hold_back(deps).await {
        tracing::warn!("Holding back self-heartbeat to {host}: {reason}");
        return None;
    }

    let queue_names: Vec<&str> = SELF_HEARTBEAT_QUEUES
        .into_iter()
        .map(QueueName::as_str)
        .collect();
    let liveness_result = tokio::time::timeout(
        DATASTORE_CHECK_TIMEOUT,
        PgJobQueue::new(deps.pool.clone()).queue_liveness(
            &queue_names,
            now,
            OVERDUE_SCHEDULED_JOB_AFTER,
        ),
    )
    .await;
    match liveness_result {
        Ok(Ok(liveness)) => {
            if let Some(reason) = evaluate_queues_hold_back(&liveness) {
                tracing::warn!("Holding back self-heartbeat to {host}: {reason}");
                return None;
            }
        }
        Ok(Err(err)) => {
            tracing::warn!(
                "Holding back self-heartbeat to {host}: the queues could not be read: {err}"
            );
            return None;
        }
        Err(_) => {
            tracing::warn!(
                "Holding back self-heartbeat to {host}: the queues could not be read: timed out"
            );
            return None;
        }
    }

    let app_version = deps
        .env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

    let secret = deps.env.get_non_empty("SELF_HEARTBEAT_SECRET");
    let bearer = secret.as_deref().and_then(bearer_of);
    if secret.is_some() && bearer.is_none() {
        tracing::warn!("SELF_HEARTBEAT_SECRET holds a character no header can carry, such as a line break: the self-heartbeat to {host} goes without it");
    }

    let client = match ou_http_kit::trusting_process_roots(
        reqwest::Client::builder()
            .timeout(SELF_HEARTBEAT_TIMEOUT)
            .redirect(redirects_of(trimmed_url, bearer.is_some()))
            // The address holds the monitor's key: a redirect is not told where it came from.
            .referer(false),
    )
    .build()
    {
        Ok(client) => client,
        Err(err) => {
            let attempt = SelfHeartbeatAttempt {
                at,
                status_code: None,
                error: Some(scrub_secret_url(&err.to_string(), trimmed_url, Some(&host))),
            };
            tracing::warn!("Self-heartbeat to {host} failed before send");
            record_attempt(deps, &attempt, Some(&host)).await;
            return Some(attempt);
        }
    };

    let mut heartbeat = client
        .post(trimmed_url)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .json(&json!({ "version": app_version }));
    if let Some(bearer) = bearer {
        heartbeat = heartbeat.header(AUTHORIZATION, bearer);
    }
    let attempt = match heartbeat.send_measured().await {
        Ok(resp) => {
            let status_code = resp.status().as_u16();
            let attempt = SelfHeartbeatAttempt {
                at,
                status_code: Some(status_code),
                error: None,
            };
            if !is_heartbeat_taken(&attempt) {
                tracing::warn!("Self-heartbeat to {host} answered with HTTP {status_code}");
            }
            attempt
        }
        Err(err) => {
            let scrubbed = scrub_secret_url(&err.to_string(), trimmed_url, Some(&host));
            tracing::warn!("Self-heartbeat to {host} did not answer: {scrubbed}");
            SelfHeartbeatAttempt {
                at,
                status_code: None,
                error: Some(scrubbed),
            }
        }
    };

    record_attempt(deps, &attempt, Some(&host)).await;
    Some(attempt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::State;
    use axum::http::header::{AUTHORIZATION, LOCATION, REFERER};
    use axum::http::{HeaderMap, StatusCode, Uri};
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use chrono::Duration as ChronoDuration;
    use ou_cache::{CacheBackend, LocalCacheBackend};
    use ou_config::EnvSource;
    use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_jobs::QueueWorkerRelease;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::net::TcpListener;

    /// Strictly parses and validates a cached JSON [`SelfHeartbeatAttempt`], matching
    /// Node's `SelfHeartbeatHealth.readAttempt`.
    fn read_self_heartbeat_attempt(raw: &str) -> Option<SelfHeartbeatAttempt> {
        let mut parsed: SelfHeartbeatAttempt = serde_json::from_str(raw).ok()?;
        DateTime::parse_from_rfc3339(&parsed.at).ok()?;
        if let Some(code) = parsed.status_code {
            if !(100..=599).contains(&code) {
                return None;
            }
            parsed.error = None;
            return Some(parsed);
        }
        let err = parsed.error.as_deref()?.trim();
        if err.is_empty() {
            return None;
        }
        parsed.error = Some(err.chars().take(MAX_HEARTBEAT_ERROR_CHARS).collect());
        Some(parsed)
    }

    #[test]
    fn host_parsing_and_secret_scrubbing_never_leak_token() {
        assert_eq!(parse_heartbeat_host(""), None);
        assert_eq!(parse_heartbeat_host("ftp://example.com/secret"), None);
        assert_eq!(parse_heartbeat_host("not a url"), None);
        assert_eq!(
            parse_heartbeat_host("https://oneuptime.com/heartbeat/super-secret-token?k=999"),
            Some("oneuptime.com".to_string())
        );
        assert_eq!(
            parse_heartbeat_host("http://127.0.0.1:8080/hb/secret-xyz"),
            Some("127.0.0.1:8080".to_string())
        );

        let secret_url = "https://oneuptime.com/heartbeat/secret-token-12345?auth=topsecret";
        let scrubbed = scrub_secret_url(
            &format!("error sending request for url ({secret_url}): connection refused"),
            secret_url,
            Some("oneuptime.com"),
        );
        assert!(!scrubbed.contains("secret-token-12345"), "{scrubbed}");
        assert!(!scrubbed.contains("topsecret"), "{scrubbed}");
        assert!(scrubbed.contains("oneuptime.com"), "{scrubbed}");
    }

    #[test]
    fn a_secret_is_a_bearer_token_that_no_debug_output_shows() {
        let bearer = bearer_of("project-secret");
        assert_eq!(
            bearer.as_ref().and_then(|bearer| bearer.to_str().ok()),
            Some("Bearer project-secret")
        );
        assert_eq!(format!("{bearer:?}"), "Some(Sensitive)");
        // One pasted over two lines is no header.
        assert_eq!(bearer_of("project\nsecret"), None);
    }

    #[test]
    fn hold_back_rules_match_legacy_node_contract() {
        let healthy = vec![
            QueueLivenessSnapshot {
                queue: "WorkerCritical".to_string(),
                workers: Some(1),
                releases: vec![QueueWorkerRelease {
                    release: Some("18.7.0".to_string()),
                    workers: 1,
                }],
                overdue: Some(0),
            },
            QueueLivenessSnapshot {
                queue: "WorkerNotifications".to_string(),
                workers: Some(1),
                releases: vec![],
                overdue: Some(4), // Non-critical overdue does NOT hold back
            },
            QueueLivenessSnapshot {
                queue: "Worker".to_string(),
                workers: Some(1),
                releases: vec![],
                overdue: Some(2),
            },
        ];
        assert_eq!(evaluate_queues_hold_back(&healthy), None);

        // Missing workers on WorkerNotifications and Worker lists queues in canonical order.
        let mut missing = healthy.clone();
        missing[1].workers = Some(0);
        missing[2].workers = Some(0);
        assert_eq!(
            evaluate_queues_hold_back(&missing).as_deref(),
            Some("no server takes jobs from WorkerNotifications, Worker")
        );

        // Overdue scheduled jobs on WorkerCritical hold back.
        let mut overdue = healthy.clone();
        overdue[0].overdue = Some(3);
        assert_eq!(
            evaluate_queues_hold_back(&overdue).as_deref(),
            Some("3 scheduled jobs of the WorkerCritical queue are more than five minutes late")
        );

        // Unknown workers (`None`) does NOT hold back.
        let mut unknown = healthy;
        unknown[0].workers = None;
        assert_eq!(evaluate_queues_hold_back(&unknown), None);
    }

    #[test]
    fn read_attempt_validates_strictly() {
        let ok = read_self_heartbeat_attempt(
            r#"{"at":"2026-12-04T12:00:00Z","statusCode":200,"error":"ignored"}"#,
        );
        assert_eq!(
            ok,
            Some(SelfHeartbeatAttempt {
                at: "2026-12-04T12:00:00Z".to_string(),
                status_code: Some(200),
                error: None,
            })
        );
        assert!(ok.as_ref().is_some_and(is_heartbeat_taken));
        assert_eq!(
            read_self_heartbeat_attempt(
                r#"{"at":"2026-12-04T12:00:00Z","statusCode":null,"error":null}"#
            ),
            None
        );
        assert_eq!(
            read_self_heartbeat_attempt(r#"{"at":"not-a-date","statusCode":200,"error":null}"#),
            None
        );
    }

    #[tokio::test]
    async fn live_self_heartbeat_holds_back_when_no_workers_and_posts_when_healthy(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let jobs = PgJobQueue::new(pool.clone());
        jobs.ensure_schema().await?;

        let received: Arc<Mutex<Vec<serde_json::Value>>> = Arc::new(Mutex::new(Vec::new()));
        let app = Router::new()
            .route(
                "/hb/secret-key-999",
                post(
                    |State(rx): State<Arc<Mutex<Vec<serde_json::Value>>>>,
                     Json(body): Json<serde_json::Value>| async move {
                        rx.lock().push(body);
                        StatusCode::OK
                    },
                ),
            )
            .with_state(Arc::clone(&received));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let cache = Arc::new(LocalCacheBackend::new(64));
        let mut env = EnvSource::new();
        env.set(
            "SELF_HEARTBEAT_URL",
            format!("http://{addr}/hb/secret-key-999"),
        );
        env.set("APP_VERSION", "18.7.0");
        let deps = ExecutorDeps::new(
            pool.clone(),
            Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            )),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_env(env);

        let now = Utc::now();

        // 1. With zero workers registered, heartbeat MUST hold back and NOT POST.
        let held = send_self_heartbeat(&deps, now).await;
        assert!(held.is_none());
        assert!(received.lock().is_empty());
        assert!(cache.get(SELF_HEARTBEAT_CACHE_KEY).await?.is_none());

        // 2. Register live workers on all 3 queues -> POSTs {"version": "18.7.0"} and caches 200.
        jobs.heartbeat_queue_workers(
            &["WorkerCritical", "WorkerNotifications", "Worker"],
            "w-live",
            Some("18.7.0"),
            Duration::from_secs(90),
        )
        .await?;
        let sent = send_self_heartbeat(&deps, now)
            .await
            .ok_or("expected heartbeat attempt")?;
        assert_eq!(sent.status_code, Some(200));
        assert!(is_heartbeat_taken(&sent));
        assert_eq!(received.lock().as_slice(), &[json!({"version": "18.7.0"})]);

        let cached = cache
            .get(SELF_HEARTBEAT_CACHE_KEY)
            .await?
            .ok_or("expected cached heartbeat attempt")?;
        let parsed = read_self_heartbeat_attempt(&cached).ok_or("expected valid cached json")?;
        assert_eq!(parsed.status_code, Some(200));

        // 3. Overdue >5m scheduled job on WorkerCritical holds back subsequent heartbeat.
        sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "idempotency_key", "available_at")
               VALUES ('WorkerCritical', '{"jobName":"SelfHeartbeat:Send","isScheduledRun":true}'::jsonb, 'queued', 'repeat:SelfHeartbeat:Send:old', $1)"#,
        )
        .bind(now - ChronoDuration::minutes(7))
        .execute(&pool)
        .await?;
        let held_overdue = send_self_heartbeat(&deps, now).await;
        assert!(held_overdue.is_none());
        assert_eq!(received.lock().len(), 1);

        // 4. When queue liveness cannot be read (e.g. `ou_cron_leases` / `ou_jobs` unavailable),
        //    heartbeat MUST hold back and NOT POST (Node `SelfHeartbeat.getHoldBack` parity).
        sqlx::query(r#"DROP TABLE "ou_cron_leases""#)
            .execute(&pool)
            .await?;
        let held_unreadable = send_self_heartbeat(&deps, now).await;
        assert!(held_unreadable.is_none());
        assert_eq!(received.lock().len(), 1);

        server.abort();
        Ok(())
    }

    /// The heartbeats an address got: the path, the bearer token and the referrer of each.
    type Heard = Arc<Mutex<Vec<(String, Option<String>, Option<String>)>>>;

    /// An address that requires the bearer token `project-secret`, as a OneUptime project that
    /// requires a secret does. `/here` sends whoever calls it on to the same address, and
    /// `/away` to `elsewhere`.
    async fn watcher(elsewhere: &str) -> std::io::Result<(String, Heard)> {
        async fn answer(
            State((elsewhere, heard)): State<(String, Heard)>,
            uri: Uri,
            headers: HeaderMap,
        ) -> Response {
            let header = |name| Some(headers.get(name)?.to_str().ok()?.to_string());
            let token = header(AUTHORIZATION);
            let is_welcome = token.as_deref() == Some("Bearer project-secret");
            let path = uri.path().to_string();
            heard.lock().push((path.clone(), token, header(REFERER)));
            let on_to = |to: String| (StatusCode::TEMPORARY_REDIRECT, [(LOCATION, to)]);
            match path.as_str() {
                "/here" => on_to("/hb/key".to_string()).into_response(),
                "/away" => on_to(format!("{elsewhere}/hb/key")).into_response(),
                _ if is_welcome => StatusCode::OK.into_response(),
                _ => StatusCode::UNAUTHORIZED.into_response(),
            }
        }
        let heard = Heard::default();
        let state = (elsewhere.to_string(), Arc::clone(&heard));
        let app = Router::new().fallback(answer).with_state(state);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok((address, heard))
    }

    #[tokio::test]
    async fn a_heartbeat_takes_its_secret_to_the_address_that_is_set_and_nowhere_else(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let jobs = PgJobQueue::new(pool.clone());
        jobs.ensure_schema().await?;
        let queues = ["WorkerCritical", "WorkerNotifications", "Worker"];
        jobs.heartbeat_queue_workers(&queues, "w-secret", None, Duration::from_secs(90))
            .await?;
        let cache = Arc::new(LocalCacheBackend::new(64));
        let (elsewhere, heard_elsewhere) = watcher("").await?;
        let (address, heard) = watcher(&elsewhere).await?;
        let log = ou_testkit::CapturedLog::default();
        let _listening = log.listen();

        // What the last heartbeat to `path` was answered, and what each address heard of it.
        let send = async |path: &str, secret: Option<&str>| {
            let mut env = EnvSource::new();
            env.set("SELF_HEARTBEAT_URL", format!("{address}{path}"));
            if let Some(secret) = secret {
                env.set("SELF_HEARTBEAT_SECRET", secret);
            }
            let service = PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            );
            let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone());
            let attempt = send_self_heartbeat(&deps.with_env(env), Utc::now()).await;
            let status = attempt.and_then(|attempt| attempt.status_code);
            let here = std::mem::take(&mut *heard.lock());
            (status, here, std::mem::take(&mut *heard_elsewhere.lock()))
        };
        let call = |path: &str, token: Option<&str>| {
            (path.to_string(), token.map(ToString::to_string), None)
        };
        let bearer = Some("Bearer project-secret");

        // None is sent while none is set, and an address that requires one says so.
        assert_eq!(
            send("/hb/key", None).await,
            (Some(401), vec![call("/hb/key", None)], vec![])
        );
        // One from a file ends in a line break.
        assert_eq!(
            send("/hb/key", Some(" project-secret\n")).await,
            (Some(200), vec![call("/hb/key", bearer)], vec![])
        );
        // It goes along to another path of the address.
        assert_eq!(
            send("/here", Some("project-secret")).await,
            (
                Some(200),
                vec![call("/here", bearer), call("/hb/key", bearer)],
                vec![]
            )
        );
        // Another address hears nothing of it: that it was sent there is the answer.
        assert_eq!(
            send("/away", Some("project-secret")).await,
            (Some(307), vec![call("/away", bearer)], vec![])
        );
        // Without a secret the heartbeat goes on there, and does not say what it was called for.
        assert_eq!(
            send("/away", None).await,
            (
                Some(401),
                vec![call("/away", None)],
                vec![call("/hb/key", None)]
            )
        );
        // One that no header can carry is left out, and the log says why.
        assert_eq!(
            send("/hb/key", Some("project-\nsecret")).await,
            (Some(401), vec![call("/hb/key", None)], vec![])
        );

        let logged = log.lines();
        let why = "SELF_HEARTBEAT_SECRET holds a character no header can carry";
        assert!(logged.iter().any(|line| line.contains(why)), "{logged:?}");
        assert!(
            !logged.iter().any(|line| line.contains("project-")),
            "{logged:?}"
        );
        let kept = cache
            .get(SELF_HEARTBEAT_CACHE_KEY)
            .await?
            .unwrap_or_default();
        assert!(kept.contains("401") && !kept.contains("project-"), "{kept}");
        Ok(())
    }

    #[tokio::test]
    async fn live_self_heartbeat_edge_cases_malformed_url_500_transport_and_ch_holdback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Pure helper edge cases: invalid status code, whitespace error, long error truncation,
        // single vs plural overdue jobs, secret scrubbing with surrounding spaces and long message.
        assert_eq!(
            read_self_heartbeat_attempt(
                r#"{"at":"2026-12-04T12:00:00Z","statusCode":999,"error":null}"#
            ),
            None
        );
        assert_eq!(
            read_self_heartbeat_attempt(
                r#"{"at":"2026-12-04T12:00:00Z","statusCode":null,"error":"   "}"#
            ),
            None
        );
        let long_err = "e".repeat(MAX_HEARTBEAT_ERROR_CHARS + 50);
        let parsed_long = read_self_heartbeat_attempt(
            &json!({
                "at": "2026-12-04T12:00:00Z",
                "statusCode": null,
                "error": long_err
            })
            .to_string(),
        );
        assert_eq!(
            parsed_long.and_then(|a| a.error).map(|e| e.chars().count()),
            Some(MAX_HEARTBEAT_ERROR_CHARS)
        );
        let scrubbed_long = scrub_secret_url(
            &format!("{} https://h.example/p?q=s", "x".repeat(250)),
            " https://h.example/p?q=s ",
            None,
        );
        assert_eq!(scrubbed_long.chars().count(), MAX_HEARTBEAT_ERROR_CHARS);
        let one_overdue = evaluate_queues_hold_back(&[QueueLivenessSnapshot {
            queue: "WorkerCritical".into(),
            workers: Some(1),
            releases: Vec::new(),
            overdue: Some(1),
        }]);
        assert!(one_overdue
            .as_deref()
            .unwrap_or("")
            .contains("1 scheduled job"));
        let two_overdue = evaluate_queues_hold_back(&[QueueLivenessSnapshot {
            queue: "WorkerCritical".into(),
            workers: Some(1),
            releases: Vec::new(),
            overdue: Some(2),
        }]);
        assert!(two_overdue
            .as_deref()
            .unwrap_or("")
            .contains("2 scheduled jobs"));

        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let jobs = PgJobQueue::new(pool.clone());
        jobs.ensure_schema().await?;
        let now = Utc::now();
        jobs.heartbeat_queue_workers(
            &["WorkerCritical", "WorkerNotifications", "Worker"],
            "w-edge",
            Some("18.8.0"),
            Duration::from_secs(90),
        )
        .await?;

        let cache = Arc::new(LocalCacheBackend::new(64));
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        // 1. Blank URL returns None; malformed URL caches INVALID_HEARTBEAT_URL_ERROR.
        let mut blank_env = EnvSource::new();
        blank_env.set("SELF_HEARTBEAT_URL", "   ");
        let blank_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_env(blank_env);
        assert!(send_self_heartbeat(&blank_deps, now).await.is_none());

        let mut bad_env = EnvSource::new();
        bad_env.set("SELF_HEARTBEAT_URL", "ftp://bad-scheme/secret");
        let bad_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_env(bad_env);
        let bad_att = send_self_heartbeat(&bad_deps, now)
            .await
            .ok_or("expected bad url attempt")?;
        assert_eq!(bad_att.error.as_deref(), Some(INVALID_HEARTBEAT_URL_ERROR));

        // 2. Unreachable ClickHouse holds back heartbeat cleanly.
        let dead_ch_listener = TcpListener::bind("127.0.0.1:0").await?;
        let dead_ch_addr = dead_ch_listener.local_addr()?;
        drop(dead_ch_listener);

        let app = Router::new().route(
            "/hb/fail",
            post(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut ok_env = EnvSource::new();
        ok_env.set("SELF_HEARTBEAT_URL", format!("http://{addr}/hb/fail"));
        let ch_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_env(ok_env.clone())
        .with_clickhouse(ClickHouseClient::new(ClickHouseConfig::new(format!(
            "http://{dead_ch_addr}"
        )))?);
        assert!(send_self_heartbeat(&ch_deps, now).await.is_none());

        // 3. Non-2xx response (HTTP 500) records status_code = Some(500), !is_heartbeat_taken.
        let fail_deps = ExecutorDeps::new(
            pool.clone(),
            Arc::clone(&pg_service),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
        )
        .with_env(ok_env);
        let att500 = send_self_heartbeat(&fail_deps, now)
            .await
            .ok_or("expected 500 attempt")?;
        assert_eq!(att500.status_code, Some(500));
        assert!(!is_heartbeat_taken(&att500));
        server.abort();

        // 4. Transport error on unreachable port records scrubbed error without leaking token.
        let mut dead_env = EnvSource::new();
        dead_env.set(
            "SELF_HEARTBEAT_URL",
            format!("http://{dead_ch_addr}/hb/top-secret-tok"),
        );
        let dead_deps = ExecutorDeps::new(pool.clone(), pg_service, cache as Arc<dyn CacheBackend>)
            .with_env(dead_env);
        let dead_att = send_self_heartbeat(&dead_deps, now)
            .await
            .ok_or("expected transport attempt")?;
        assert!(dead_att.status_code.is_none());
        let err_text = dead_att.error.as_deref().unwrap_or("");
        assert!(!err_text.contains("top-secret-tok"), "{err_text}");
        Ok(())
    }
}
