//! Admin Dashboard › OneUptime Health against live PostgreSQL, ClickHouse and
//! Valkey: each dashboard answers what its page (`ee/AdminDashboard/Health/*.tsx`)
//! parses - the queues from `ou_jobs` / `ou_job_dead_letters`, never an empty
//! list for a read that failed - and the query console runs PostgreSQL,
//! ClickHouse and Valkey as `QueryConsole.tsx` reads its answer.

#[path = "support/fake_valkey.rs"]
mod fake_valkey;
#[path = "support/identity.rs"]
mod identity;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_valkey::{Info, Later};
use fred::interfaces::KeysInterface;
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_cache::{LocalCacheBackend, ServerCache, ValkeyCacheBackend, ValkeyTimeouts, ValkeyTls};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_ee::admin_health::{
    config_max_clients, failed_jobs_for_queue, postgres_cluster_health, postgres_stats,
    queue_stats, read_queue_counts, read_recent_queue_failures, read_valkey_info_snapshot,
    support_queue_names, valkey_max_clients, valkey_stats, valkey_stats_payload,
};
use ou_ee::admin_health_clickhouse::{
    clickhouse_cluster_health, clickhouse_connected, project_names, telemetry_ingestion_by_project,
    telemetry_ingestion_by_signal, tiered_storage,
};
use ou_ee::admin_query_console::{
    run_clickhouse_query, run_console_query, run_postgres_query, run_valkey_commands,
    run_valkey_commands_within, ConsoleTargets, QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE,
};
use ou_ee::governance::{build_pg_admin_health_router, PgGovernanceApiState, PgGovernanceStore};
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_security::ClusterKeyAuthorization;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::cron::{FnJobHandler, HandlerError, WorkerJobHandler};
use ou_workers::execution::{InMemoryRunRecorder, PgCronLeaseStore};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{PgProcessRegistry, PgQueueBackend, WorkerConfig, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn license_provider() -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;
    let now = Utc::now();
    let (_, token) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "health-lic".to_string(),
            license_key: "health-key".to_string(),
            company_name: "HealthCo".to_string(),
            user_limit: None,
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(false),
        },
    )?;
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            db_token: Some(token),
            ..LicenseInputs::default()
        })),
        ring,
    )))
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    let request = match body {
        Some(value) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&value)?))?,
        None => builder.body(Body::empty())?,
    };
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

fn unreachable_clickhouse() -> Result<ClickHouseClient, Box<dyn std::error::Error>> {
    Ok(ClickHouseClient::new(ClickHouseConfig::new(
        "http://127.0.0.1:1",
    ))?)
}

async fn valkey() -> Result<Option<ValkeyCacheBackend>, Box<dyn std::error::Error>> {
    match ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? {
        Some(url) => Ok(Some(ValkeyCacheBackend::connect(&url).await?)),
        None => Ok(None),
    }
}

fn router(
    pool: PgPool,
    clickhouse: ClickHouseClient,
    cache: Option<Arc<dyn ServerCache>>,
    license: Arc<LicenseProvider>,
    is_billing_enabled: bool,
    ids: &Identities,
) -> Router {
    build_pg_admin_health_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled,
            license,
            cluster_key: ClusterKeyAuthorization::in_memory(None, "unused"),
            store: Arc::new(PgGovernanceStore::new(pool, clickhouse, cache)),
        }),
        ids.auth(),
    )
}

/// Jobs, dead letters and worker heartbeats of the `Worker` and `Telemetry` queues.
async fn seed_queues(pool: &PgPool) -> TestResult {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at", "idempotency_key")
           VALUES ('Worker', '{"jobName":"Due"}', 'queued', NOW() - INTERVAL '1 minute', NULL),
                  ('Worker', '{"jobName":"Later"}', 'queued', NOW() + INTERVAL '1 hour', NULL),
                  ('Worker', '{"jobName":"Cron","isScheduledRun":true}', 'queued', NOW() + INTERVAL '1 hour', NULL),
                  ('Worker', '{"jobName":"Repeat"}', 'queued', NOW() + INTERVAL '2 hours', 'repeat:Repeat'),
                  ('Worker', '{"jobName":"Late","isScheduledRun":true}', 'queued', NOW() - INTERVAL '1 hour', NULL),
                  ('Worker', '{"jobName":"Busy"}', 'running', NOW(), NULL),
                  ('Worker', '{"jobName":"Done"}', 'completed', NOW(), NULL)"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters" ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
           VALUES (41, 'Worker', '{"jobName":"Sync 123e4567-e89b-12d3-a456-426614174000","data":{"projectId":"p","token":"secret-value"}}', 5, 'Job timeout of 300000ms exceeded', NOW() - INTERVAL '5 minutes'),
                  (42, 'Worker', '{"jobName":"Old"}', 3, NULL, NOW() - INTERVAL '2 hours'),
                  (40, 'Telemetry', '{"logs":[0]}', 1, 'Job stalled more than allowable limit', NOW() - INTERVAL '40 minutes'),
                  (43, 'Telemetry', '{"logs":[1,2]}', 1, 'missing lock for job', NOW() - INTERVAL '30 minutes')"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_cron_leases" ("job_name", "owner_id", "lease_expires_at")
           VALUES ('queue-worker:Worker:a', '18.7.0', NOW() + INTERVAL '1 minute'),
                  ('queue-worker:Worker:b', '18.7.0', NOW() + INTERVAL '1 minute'),
                  ('queue-worker:Telemetry:c', 'unknown', NOW() + INTERVAL '1 minute')"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The workers of `MonitorIngest` take what probes, agents and emails report, which waits under
/// names of its own.
#[tokio::test]
async fn background_queues_count_each_kind_of_report_with_its_queue() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "available_at")
           VALUES ('incoming-email', '{}', 'queued', NOW() - INTERVAL '1 minute'),
                  ('probe-offline-report', '{}', 'queued', NOW() - INTERVAL '1 minute'),
                  ('server-monitor-ingest', '{}', 'running', NOW()),
                  ('MonitorIngest', '{}', 'queued', NOW() - INTERVAL '1 minute')"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ou_job_dead_letters"
               ("original_job_id", "queue", "payload", "attempts", "last_error", "failed_at")
           VALUES (1, 'incoming-email', '{"subject":"Down"}', 3, 'refused', NOW()),
                  (2, 'MonitorIngest', '{"jobName":"Process"}', 3, 'refused', NOW() - INTERVAL '1 minute')"#,
    )
    .execute(&pool)
    .await?;

    let queues = queue_stats(&pool, Utc::now()).await;
    assert_eq!(queues.len(), support_queue_names().len());
    let ingest = queues
        .iter()
        .find(|queue| queue["name"] == "MonitorIngest")
        .ok_or("MonitorIngest")?;
    assert_eq!(ingest["waiting"], 3, "{ingest}");
    assert_eq!(ingest["active"], 1, "{ingest}");
    assert_eq!(ingest["failed"], 2, "{ingest}");
    assert_eq!(ingest["recentFailures"]["lastHour"], 2, "{ingest}");
    assert_eq!(
        ingest["recentFailures"]["job"], "incoming-email",
        "{ingest}"
    );

    let failed = failed_jobs_for_queue(&pool, "MonitorIngest").await?;
    let names: Vec<&Value> = failed.iter().map(|job| &job["name"]).collect();
    assert_eq!(names, ["incoming-email", "Process"]);
    assert!(failed_jobs_for_queue(&pool, "Worker").await?.is_empty());
    Ok(())
}

/// What a webhook's request failed for, its password in its words.
#[derive(Debug)]
struct Refused;

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("connection refused by 10.0.0.7:443 (password=hunter2)")
    }
}

impl std::error::Error for Refused {}

/// A webhook's request that was not sent, caused by [`Refused`].
#[derive(Debug)]
struct Unsent(Refused);

impl std::fmt::Display for Unsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("error sending request to https://hooks.example.com/in")
    }
}

impl std::error::Error for Unsent {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

/// A worker on `pool`, as a server builds one, that works every queue.
async fn booted_worker(pool: &PgPool) -> Result<Arc<WorkerRuntime>, Box<dyn std::error::Error>> {
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.8.0"),
        ("WORKER_QUEUES", "all"),
        ("WORKER_CRON_STAGGER_ENABLED", "false"),
    ]));
    config.worker_id = "worker-a".to_string();
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        Arc::new(PgQueueBackend::new(pool.clone())),
        Arc::new(PgCronLeaseStore::new(pool.clone())),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(PgProcessRegistry::new(pool.clone())),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    ));
    runtime
        .init_catalog(DomainExecutorRegistry::ported_only())
        .await?;
    runtime.open_boot_gate();
    Ok(runtime)
}

/// A job fails through the PostgreSQL queue as a server runs it - both its
/// attempts, for an error whose cause holds a password, its body holding a
/// key - and the failed-job view answers, in the keys `BackgroundQueues.tsx`
/// reads, its reason, each attempt's error with its cause, the lines the
/// worker wrote of each attempt, the options it ran with and its attempts,
/// with neither secret in any of it.
#[tokio::test]
async fn a_job_that_failed_in_the_queue_answers_its_causes_log_and_options() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let worker = booted_worker(&pool).await?;
    let webhook: Arc<dyn WorkerJobHandler> = FnJobHandler::new("Test:Webhook", |_| {
        std::future::ready(Err(HandlerError::caused_by(&Unsent(Refused))))
    });
    worker
        .dictionary()
        .register_handler("Test:Webhook", Some(30_000), webhook);
    let mut job = EnqueueJob::new(
        "Worker",
        json!({
            "jobName": "Test:Webhook",
            "data": { "url": "https://hooks.example.com/in", "apiKey": "sk-live-0123456789abcdef" },
        }),
    );
    job.max_attempts = 2;
    job.priority = 1;
    job.idempotency_key = Some("webhook-7".to_string());
    let id = queue.enqueue(&job).await?.ok_or("queued")?;
    worker
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("the first attempt")?;
    // Its retry, due now rather than in five seconds.
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = NOW() WHERE "id" = $1"#)
        .bind(id)
        .execute(&pool)
        .await?;
    worker
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("the second attempt")?;

    let ids = Identities::new();
    let admin = ids.master_admin()?;
    let app = router(
        pool.clone(),
        unreachable_clickhouse()?,
        None,
        license_provider()?,
        false,
        &ids,
    );
    let (status, answer) = send(&app, "GET", "/queues/Worker/failed-jobs", &[admin], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["name"], "Worker");
    assert_eq!(answer["stats"]["failed"], 1);
    let failed = &answer["failedJobs"][0];
    assert_eq!(failed["id"], id.to_string());
    assert_eq!(failed["name"], "Test:Webhook");
    assert_eq!(failed["attemptsMade"], 2);
    assert_eq!(
        failed["failedReason"],
        "job failed: error sending request to https://hooks.example.com/in"
    );
    assert_eq!(failed["failureCategory"], "error");
    // Each attempt's error, with the error that caused it.
    let stack = failed["stackTrace"].as_str().ok_or("a stack trace")?;
    let attempts: Vec<&str> = stack
        .lines()
        .filter(|line| line.starts_with("Attempt "))
        .collect();
    assert_eq!(
        attempts,
        [
            "Attempt 1: job failed: error sending request to https://hooks.example.com/in",
            "Attempt 2: job failed: error sending request to https://hooks.example.com/in",
        ]
    );
    let causes: Vec<&str> = stack
        .lines()
        .filter(|line| line.starts_with("Caused by: "))
        .collect();
    assert_eq!(causes.len(), 2, "{stack}");
    assert!(causes.iter().all(|cause| cause
        .starts_with("Caused by: connection refused by 10.0.0.7:443 (password = [REDACTED])")));
    // The lines the worker wrote of both attempts.
    let logs: Vec<&str> = failed["logs"]
        .as_array()
        .ok_or("logs")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(logs.len(), 4, "{logs:?}");
    for attempt in [0, 2] {
        assert!(
            logs[attempt].contains("] Started \"Test:Webhook\" (timeout: 30s"),
            "{logs:?}"
        );
        assert!(
            logs[attempt + 1].ends_with(
                "] Failed with error: error sending request to https://hooks.example.com/in"
            ),
            "{logs:?}"
        );
    }
    assert_eq!(failed["lastStep"], Value::Null);
    // The options it ran with.
    let options = &failed["options"];
    assert_eq!(options["attempts"], 2);
    assert_eq!(
        options["backoff"],
        json!({ "type": "exponential", "delay": 5000 })
    );
    assert_eq!(options["priority"], 1);
    assert_eq!(options["deduplication"], json!({ "id": "webhook-7" }));
    assert_eq!(options["timeout"], 30_000);
    assert_eq!(options["removeOnFail"], json!({ "count": 100 }));
    assert_eq!(failed["configuredTimeoutMs"], 30_000);
    assert_eq!(failed["priority"], 1);
    assert_eq!(failed["deduplicationId"], "webhook-7");
    assert_eq!(failed["processedBy"], "worker-a");
    for time in ["createdAt", "processedAt", "finishedAt"] {
        assert!(
            failed[time].as_str().is_some_and(|at| at.ends_with('Z')),
            "{time}"
        );
    }
    assert!(failed["runDurationMs"].is_number() && failed["totalDurationMs"].is_number());
    assert_eq!(failed["dataKeys"], json!(["apiKey", "url"]));
    assert_eq!(failed["data"]["url"], "https://hooks.example.com/in");
    let said = answer.to_string();
    for secret in ["hunter2", "sk-live-0123456789abcdef"] {
        assert!(!said.contains(secret), "{secret} in {said}");
    }
    Ok(())
}

#[tokio::test]
async fn queues_are_read_from_the_job_tables_and_never_answer_a_failed_read_as_empty() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    seed_queues(&pool).await?;
    let now = Utc::now();

    let queues = queue_stats(&pool, now).await;
    let names: Vec<&str> = queues.iter().filter_map(|q| q["name"].as_str()).collect();
    assert_eq!(names, support_queue_names());
    let worker = queues
        .iter()
        .find(|q| q["name"] == "Worker")
        .ok_or("Worker")?;
    assert_eq!(worker["waiting"], 2);
    assert_eq!(worker["active"], 1);
    assert_eq!(worker["completed"], 1);
    assert_eq!(worker["failed"], 2);
    assert_eq!(worker["delayed"], 1);
    assert_eq!(worker["scheduled"], 2);
    assert_eq!(worker["repeatable"], 2);
    assert_eq!(worker["total"], 9);
    assert_eq!(worker["workers"], 2);
    assert_eq!(
        worker["workerReleases"],
        json!([{ "release": "18.7.0", "workers": 2 }])
    );
    assert_eq!(worker["overdue"], 1);
    assert_eq!(worker["error"], false);
    assert_eq!(worker["recentFailures"]["lastHour"], 1);
    assert_eq!(worker["recentFailures"]["lastFifteenMinutes"], 1);
    assert_eq!(worker["recentFailures"]["job"], "Sync <id>");
    assert_eq!(
        worker["recentFailures"]["reason"],
        "Job timeout of 300000ms exceeded"
    );
    let telemetry = queues
        .iter()
        .find(|q| q["name"] == "Telemetry")
        .ok_or("Telemetry")?;
    assert_eq!(
        telemetry["workerReleases"],
        json!([{ "release": null, "workers": 1 }])
    );
    assert_eq!(telemetry["recentFailures"]["lastFifteenMinutes"], 0);
    assert_eq!(telemetry["recentFailures"]["lastHour"], 2);
    assert_eq!(
        telemetry["recentFailures"]["reason"],
        "missing lock for job"
    );
    assert_eq!(telemetry["recentFailures"]["job"], "Telemetry");
    let idle = queues
        .iter()
        .find(|q| q["name"] == "Runbook")
        .ok_or("Runbook")?;
    assert_eq!(idle["workers"], 0);
    assert_eq!(idle["total"], 0);
    assert_eq!(idle["recentFailures"]["lastAt"], Value::Null);

    let counts = read_queue_counts(&pool, &["Worker"]).await?;
    assert_eq!(counts.get("Worker").map(|c| c.waiting), Some(2));
    let recent = read_recent_queue_failures(&pool, &["Worker"], now).await?;
    assert!(recent.contains_key("Worker"));

    let failed = failed_jobs_for_queue(&pool, "Worker").await?;
    assert_eq!(failed.len(), 2);
    assert_eq!(failed[0]["id"], "41");
    assert_eq!(
        failed[0]["name"],
        "Sync 123e4567-e89b-12d3-a456-426614174000"
    );
    assert_eq!(failed[0]["attemptsMade"], 5);
    assert_eq!(failed[0]["failureCategory"], "timeout");
    assert_eq!(failed[0]["dataKeys"], json!(["projectId", "token"]));
    assert_eq!(failed[0]["data"]["projectId"], "p");
    assert_ne!(failed[0]["data"]["token"], "secret-value");
    assert_eq!(failed[0]["logs"], json!([]));
    assert_eq!(failed[0]["stackTrace"], Value::Null);
    assert!(failed[0]["finishedAt"]
        .as_str()
        .is_some_and(|at| at.ends_with('Z')));
    assert_eq!(failed[1]["failedReason"], "");
    assert_eq!(failed[1]["failureCategory"], "error");
    let telemetry_failed = failed_jobs_for_queue(&pool, "Telemetry").await?;
    assert_eq!(telemetry_failed[0]["name"], "Telemetry");
    assert_eq!(telemetry_failed[0]["dataKeys"], json!(["logs"]));
    assert_eq!(telemetry_failed[0]["failureCategory"], "stalled");

    let closed = closed_pool().await;
    let unread = queue_stats(&closed, now).await;
    assert_eq!(unread.len(), 13);
    assert!(unread.iter().all(|q| q["error"] == true
        && q["errorMessage"].as_str().is_some_and(|m| !m.is_empty())
        && q["workers"].is_null()
        && q.get("waiting").is_none()));
    assert!(failed_jobs_for_queue(&closed, "Worker").await.is_err());
    assert!(read_queue_counts(&closed, &["Worker"]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn postgres_answers_its_cluster_health_or_says_it_is_unreachable() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let stats = postgres_stats(&pool).await;
    assert_eq!(stats["connected"], true);
    assert!(stats["databaseSizeInBytes"]
        .as_f64()
        .is_some_and(|size| size > 0.0));
    let health = postgres_cluster_health(&pool).await;
    assert_eq!(health["connected"], true);
    assert_eq!(health["role"], "primary");
    assert_eq!(health["isInRecovery"], false);
    assert!(health["serverVersion"].is_string());
    assert!(health["uptimeSeconds"].is_number());
    assert!(health["replication"].is_array());
    assert!(health["replicationSlots"].is_array());
    assert!(health["connections"]["maxConnections"].is_number());
    assert!(health["connections"]["total"].is_number());
    assert!(health["database"]["numBackends"].is_number());
    assert!(health["database"].get("statsReset").is_some());
    assert!(health["wraparound"]["maxXidAge"].is_number());
    assert!(health["wraparound"]["autovacuumFreezeMaxAge"].is_number());
    let largest = health["topTablesBySize"].as_array().ok_or("sizes")?;
    assert!(!largest.is_empty());
    assert!(largest[0]["name"]
        .as_str()
        .is_some_and(|name| name.starts_with("public.")));
    assert!(largest[0]["totalSizeInBytes"].is_number());
    assert!(health["topTablesByDeadTuples"].is_array());
    assert!(health["databaseSizeInBytes"].is_number());

    // Once the database's statistics are reset (this test's own database),
    // its card says when.
    let before = Utc::now() - ChronoDuration::minutes(1);
    sqlx::query("SELECT pg_stat_reset()").execute(&pool).await?;
    let reset = postgres_cluster_health(&pool).await;
    let reset_at = reset["database"]["statsReset"]
        .as_str()
        .ok_or("statsReset")?;
    assert!(reset_at.ends_with('Z'), "{reset_at}");
    let reset_at = DateTime::parse_from_rfc3339(reset_at)?.with_timezone(&Utc);
    assert!(
        reset_at >= before && reset_at <= Utc::now() + ChronoDuration::minutes(1),
        "{reset_at}"
    );

    let closed = closed_pool().await;
    assert_eq!(
        postgres_stats(&closed).await,
        json!({ "connected": false, "databaseSizeInBytes": null })
    );
    let unreachable = postgres_cluster_health(&closed).await;
    assert_eq!(unreachable["connected"], false);
    assert_eq!(unreachable["replication"], json!([]));
    assert_eq!(unreachable["connections"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn valkey_answers_its_memory_clients_and_persistence() -> TestResult {
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    let stats = valkey_stats(Some(&valkey)).await;
    assert_eq!(stats["connected"], true);
    assert!(stats["usedMemoryInBytes"]
        .as_f64()
        .is_some_and(|used| used > 0.0));
    assert!(stats["maxMemoryInBytes"].is_number());
    assert!(stats["maxMemoryPolicy"].is_string());
    assert!(stats["maxClients"].as_f64().is_some_and(|max| max > 0.0));
    assert!(stats["rdbLastBgsaveStatus"].is_string());
    assert!(stats["aofEnabled"].is_boolean());
    let snapshot = read_valkey_info_snapshot(&valkey).await?;
    assert!(snapshot.uptime_in_seconds > 0.0);
    let from_config = config_max_clients(&valkey).await;
    assert_eq!(from_config, snapshot.max_clients);
    assert_eq!(
        valkey_max_clients(&valkey, &BTreeMap::new()).await,
        from_config
    );
    assert_eq!(valkey_stats(None).await["connected"], false);
    assert_eq!(valkey_stats(None).await["configured"], false);
    Ok(())
}

#[tokio::test]
async fn a_valkey_that_refuses_info_is_answered_as_not_connected() -> TestResult {
    // Valkey's answer to an ACL user without `+info`, on a Valkey that took
    // the server's own two connections.
    let refusing =
        ValkeyCacheBackend::connect(&fake_valkey::start(2, Info::Refused, Later::Full).await?)
            .await?;
    let snapshot = read_valkey_info_snapshot(&refusing).await;
    assert!(
        snapshot
            .as_ref()
            .is_err_and(|e| e.contains("no permissions to run the 'info' command")),
        "{snapshot:?}"
    );
    assert_eq!(
        valkey_stats(Some(&refusing)).await,
        valkey_stats_payload(None)
    );
    Ok(())
}

/// A server that started while its Valkey was away has one: its page and its query console say that
/// it is not connected, and not that the server runs without it.
#[tokio::test]
async fn a_valkey_that_is_away_is_answered_as_not_connected() -> TestResult {
    let (tls, briefly) = (ValkeyTls::default(), Duration::from_millis(100));
    let timeouts = ValkeyTimeouts {
        command: Some(briefly),
        ..ValkeyTimeouts::default()
    };
    let nowhere = "redis://127.0.0.1:1";
    let away = ValkeyCacheBackend::connect_or_go_on(nowhere, &tls, timeouts, briefly).await?;
    let ids = Identities::new();
    let admin = ids.session_with_id(
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
        true,
    )?;
    let away = Arc::new(away);
    let app = router(
        closed_pool().await,
        unreachable_clickhouse()?,
        Some(Arc::clone(&away) as Arc<dyn ServerCache>),
        license_provider()?,
        false,
        &ids,
    );
    let (status, page) = send(&app, "GET", "/redis", &[admin], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page, valkey_stats_payload(None));
    // With Valkey away, session reauthentication cannot be verified so /query/redis fails closed.
    let ping = Some(json!({ "query": "PING" }));
    let (status, _) = send(&app, "POST", "/query/redis", &[admin], ping).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        run_valkey_commands(Some(away.as_ref()), "PING", true).await,
        Err("Valkey is not connected on this instance.".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn clickhouse_answers_its_cluster_and_the_telemetry_it_takes_in() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let database = ch_db.database().to_string();
    assert!(clickhouse_connected(&clickhouse).await);

    let health = clickhouse_cluster_health(&clickhouse, "oneuptime", &database).await;
    assert_eq!(health["connected"], true);
    assert_eq!(health["clusterName"], "oneuptime");
    let clusters = health["clusters"].as_array().ok_or("clusters")?;
    assert!(!clusters.is_empty());
    for key in [
        "shardNum",
        "replicaNum",
        "hostName",
        "errorsCount",
        "slowdownsCount",
        "estimatedRecoveryTime",
        "dataSizeInBytes",
        "diskFreeInBytes",
        "diskTotalInBytes",
    ] {
        assert!(clusters[0].get(key).is_some(), "{key}");
    }
    assert!(health["distributedDdlQueue"]["byStatus"].is_array());
    assert!(health["distributedInsertQueue"]["tables"].is_array());
    assert!(health["unhealthyReplicas"].is_array());
    assert!(health["replicationQueue"].is_array());
    assert!(health["keeperConnection"].is_array());
    let disks = health["tieredStorage"]["disks"].as_array().ok_or("disks")?;
    assert!(disks.iter().any(|disk| disk["tier"] == "hot"));
    assert!(health["tieredStorage"]["warnings"].is_array());

    let empty = telemetry_ingestion_by_project(&clickhouse, &pool, &database).await;
    assert_eq!(empty["connected"], true);
    assert_eq!(empty["projects"], json!([]));

    let project_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Health Project', 'health-project')"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let at = Utc::now() - ChronoDuration::seconds(5);
    let at_text = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let retention = (at + ChronoDuration::days(15))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let rows: String = (0..2)
        .map(|index| {
            json!({
                "_id": Uuid::new_v4().to_string(),
                "createdAt": at_text,
                "projectId": project_id.to_string(),
                "time": format!("{at_text}.000000000"),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or(0),
                "severityText": "INFO",
                "severityNumber": 9,
                "body": format!("health {index}"),
                "retentionDate": retention,
            })
            .to_string()
                + "\n"
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("LogItemV3Local", rows.as_bytes())
        .await?;

    let ingestion = telemetry_ingestion_by_signal(&clickhouse, "oneuptime", &database).await;
    assert_eq!(ingestion["connected"], true);
    let tables = ingestion["tables"].as_array().ok_or("tables")?;
    assert_eq!(tables.len(), 3);
    assert_eq!(tables[0]["telemetryType"], "Logs");
    assert_eq!(tables[0]["table"], "LogItemV3");
    assert_eq!(tables[0]["available"], true);
    assert_eq!(tables[0]["lastMinute"], 2);
    assert_eq!(tables[0]["lastHour"], 2);
    assert_eq!(tables[0]["lastDay"], 2);
    assert!(tables[0]["uncompressedBytes"]
        .as_f64()
        .is_some_and(|bytes| bytes > 0.0));
    assert_eq!(tables[1]["telemetryType"], "Metrics");
    assert_eq!(tables[1]["lastDay"], 0);
    assert_eq!(tables[2]["table"], "SpanItemV3");

    let by_project = telemetry_ingestion_by_project(&clickhouse, &pool, &database).await;
    assert_eq!(by_project["connected"], true);
    assert_eq!(by_project["truncated"], false);
    assert_eq!(by_project["maxProjectsPerSignal"], 500);
    assert_eq!(
        by_project["signals"][0],
        json!({ "telemetryType": "Logs", "available": true, "truncated": false })
    );
    let project = &by_project["projects"][0];
    assert_eq!(project["projectId"], project_id.to_string());
    assert_eq!(project["projectName"], "Health Project");
    assert_eq!(project["lastDay"], 2);
    assert_eq!(project["signals"][0]["lastMinute"], 2);
    assert_eq!(project["signals"][1]["lastDay"], 0);

    let closed = closed_pool().await;
    let unnamed = telemetry_ingestion_by_project(&clickhouse, &closed, &database).await;
    assert_eq!(unnamed["projects"][0]["projectName"], Value::Null);
    assert!(project_names(&closed, &[project_id.to_string()])
        .await
        .is_empty());

    let missing_tables =
        telemetry_ingestion_by_signal(&clickhouse, "oneuptime", "no_such_database").await;
    assert_eq!(missing_tables["tables"][0]["available"], false);
    assert_eq!(missing_tables["tables"][0]["lastMinute"], Value::Null);

    let unreachable = unreachable_clickhouse()?;
    assert!(!clickhouse_connected(&unreachable).await);
    let down = clickhouse_cluster_health(&unreachable, "oneuptime", &database).await;
    assert_eq!(down["connected"], false);
    assert_eq!(down["clusterName"], Value::Null);
    assert_eq!(down["clusters"], json!([]));
    assert_eq!(
        telemetry_ingestion_by_signal(&unreachable, "oneuptime", &database).await,
        json!({ "connected": false, "tables": [] })
    );
    assert_eq!(
        telemetry_ingestion_by_project(&unreachable, &pool, &database).await["connected"],
        false
    );
    let no_storage = tiered_storage(&unreachable, "oneuptime", &database).await;
    assert_eq!(no_storage["disks"], json!([]));
    assert_eq!(no_storage["hasObjectStorage"], false);
    Ok(())
}

#[tokio::test]
async fn the_postgres_console_answers_rows_as_values() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let typed = run_postgres_query(
        &pool,
        r#"SELECT 1::int4 AS i, 9007199254740993::int8 AS big, 1.10::numeric AS num,
                  1.5::float8 AS f, true AS b, '0b5e2f4a-1c2d-4e5f-8a9b-0c1d2e3f4a5b'::uuid AS id,
                  '2024-01-02 03:04:05+00'::timestamptz AS at, '2024-01-02'::date AS d,
                  '{"a":[1]}'::jsonb AS j, '\xdeadbeef'::bytea AS raw, NULL::text AS nothing"#,
        true,
        100,
    )
    .await?;
    assert_eq!(
        typed["rows"][0],
        json!({
            "i": 1, "big": "9007199254740993", "num": "1.10", "f": 1.5, "b": true,
            "id": "0b5e2f4a-1c2d-4e5f-8a9b-0c1d2e3f4a5b", "at": "2024-01-02T03:04:05.000Z",
            "d": "2024-01-02T00:00:00.000Z", "j": { "a": [1] }, "raw": "0xdeadbeef", "nothing": null,
        })
    );
    assert_eq!(
        typed["columns"],
        json!(["i", "big", "num", "f", "b", "id", "at", "d", "j", "raw", "nothing"])
    );
    assert_eq!(
        typed["columnTypes"][1],
        json!({ "name": "big", "type": "int8" })
    );
    assert_eq!(typed["readOnly"], true);
    assert_eq!(typed["message"], Value::Null);
    assert!(typed["executionTimeMs"].is_number());

    let limited = run_postgres_query(&pool, "SELECT generate_series(1, 5) AS n;", true, 2).await?;
    assert_eq!(limited["rowsReturned"], 2);
    assert_eq!(limited["truncated"], true);
    let shown = run_postgres_query(&pool, "SHOW server_version", true, 10).await?;
    assert_eq!(shown["columns"], json!(["server_version"]));
    let explained = run_postgres_query(&pool, "EXPLAIN SELECT 1", true, 10).await?;
    assert_eq!(explained["rowsReturned"], 1);
    let escaped = run_postgres_query(&pool, r"SELECT E'it''s\'' AS quoted", true, 10).await?;
    assert_eq!(escaped["rows"], json!([{ "quoted": "it's'" }]));

    // Adversarial read-only breakout payloads (E'\'' / E'\\' / newline continuation / unclosed
    // literals) and comment-obfuscated host-access calls must be refused and leave the DB untouched.
    for breakout in [
        r"SELECT E'\''; COMMIT; CREATE TABLE pwned(x int); -- '",
        r"SELECT E'\\'; COMMIT; CREATE TABLE pwned(x int); -- '",
        "SELECT E'a'\n'\\''; COMMIT; CREATE TABLE pwned(x int); -- '",
        "SELECT 'unclosed",
    ] {
        assert!(
            run_postgres_query(&pool, breakout, true, 10).await.is_err(),
            "expected read-only breakout rejected on live PG: {breakout}"
        );
    }
    for host_bypass in [
        r#"COPY "console_probe" TO /*x*/ '/tmp/pwn'"#,
        "SELECT pg_read_file/*x*/('/etc/passwd')",
        r#"SELECT "pg_read_file"/*x*/('/etc/passwd')"#,
    ] {
        assert!(
            run_postgres_query(&pool, host_bypass, false, 10)
                .await
                .is_err(),
            "expected host-access bypass rejected on live PG: {host_bypass}"
        );
    }
    let pwned_exists: Option<String> = sqlx::query_scalar("SELECT to_regclass('pwned')::text")
        .fetch_one(&pool)
        .await?;
    assert_eq!(pwned_exists, None);

    let created =
        run_postgres_query(&pool, "CREATE TABLE console_probe (id int)", false, 10).await?;
    assert_eq!(created["message"], "Statement(s) executed successfully.");
    assert_eq!(created["affectedRows"], Value::Null);
    let inserted = run_postgres_query(
        &pool,
        "INSERT INTO console_probe VALUES (1), (2)",
        false,
        10,
    )
    .await?;
    assert_eq!(inserted["affectedRows"], 2);
    assert_eq!(
        inserted["message"],
        "Statement executed. 2 row(s) affected."
    );
    let written =
        run_postgres_query(&pool, "SELECT id FROM console_probe ORDER BY id", false, 1).await?;
    assert_eq!(written["rows"], json!([{ "id": 1 }]));
    assert_eq!(written["totalRows"], 2);
    assert_eq!(written["truncated"], true);
    assert_eq!(written["readOnly"], false);

    let refused = run_postgres_query(&pool, "INSERT INTO console_probe VALUES (3)", true, 10).await;
    assert!(refused.is_err_and(|e| e.contains("Read-only mode allows only")));
    let refused_cte = run_postgres_query(
        &pool,
        "WITH w AS (INSERT INTO console_probe VALUES (3) RETURNING id) SELECT * FROM w",
        true,
        10,
    )
    .await;
    assert!(refused_cte
        .is_err_and(|e| e.contains("read-only transaction") || e.contains("data-modifying")));
    for bypass in [
        "DO $$ BEGIN INSERT INTO console_probe VALUES (4); END $$",
        "SELECT set_config('statement_timeout', '0', true)",
        "SELECT pg_stat_reset()",
        "SELECT pg_notify('ch', 'msg')",
        "SELECT pg_advisory_unlock(1)",
        r#"SELECT U&"pg_read_\0066ile"('/etc/passwd')"#,
        "SELECT $é$'$é$; SELECT pg_read_file('/etc/passwd') -- '",
    ] {
        assert!(
            run_postgres_query(&pool, bypass, true, 10).await.is_err(),
            "expected live PG read-only rejection: {bypass}"
        );
    }
    let missing = run_postgres_query(&pool, "SELECT * FROM missing_table_xyz", true, 10).await;
    assert!(missing.is_err_and(|e| e.contains("missing_table_xyz")));
    let bad_write = run_postgres_query(&pool, "DROP TABLE missing_table_xyz", false, 10).await;
    assert!(bad_write.is_err_and(|e| e.contains("missing_table_xyz")));
    assert!(run_postgres_query(&pool, "SELECT 1; SELECT 2", true, 10)
        .await
        .is_err());
    assert!(
        run_postgres_query(&pool, "SELECT pg_ls_dir('.')", false, 10)
            .await
            .is_err()
    );
    let rows = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM console_probe")
        .fetch_one(&pool)
        .await?;
    assert_eq!(rows, 2);
    assert!(
        run_postgres_query(&closed_pool().await, "SELECT 1", true, 10)
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn the_clickhouse_console_reads_under_readonly_and_writes_on_request() -> TestResult {
    let Some((_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let typed = run_clickhouse_query(
        &clickhouse,
        "SELECT toUInt64(1) AS n, toDateTime('2024-01-02 03:04:05', 'UTC') AS at, toUUID('0b5e2f4a-1c2d-4e5f-8a9b-0c1d2e3f4a5b') AS id, 1.5 AS f, CAST(NULL AS Nullable(String)) AS nothing, getSetting('readonly') AS ro;",
        true,
        100,
    )
    .await?;
    assert_eq!(typed["rows"][0]["n"], "1");
    assert_eq!(typed["rows"][0]["at"], "2024-01-02 03:04:05");
    assert_eq!(
        typed["rows"][0]["id"],
        "0b5e2f4a-1c2d-4e5f-8a9b-0c1d2e3f4a5b"
    );
    assert_eq!(typed["rows"][0]["f"], 1.5);
    assert_eq!(typed["rows"][0]["nothing"], Value::Null);
    assert_eq!(typed["rows"][0]["ro"].to_string().trim_matches('"'), "2");
    assert_eq!(
        typed["columnTypes"][0],
        json!({ "name": "n", "type": "UInt64" })
    );
    assert_eq!(typed["truncated"], false);

    // A read that ends in a `--` comment, or in more than one semicolon, is
    // answered as Node's client sent it: its rows, not ClickHouse's default
    // format read as no rows at all.
    let commented =
        run_clickhouse_query(&clickhouse, "SELECT 42 AS answer -- the answer", true, 10).await?;
    assert_eq!(commented["columns"], json!(["answer"]));
    assert_eq!(commented["rows"], json!([{ "answer": 42 }]));
    let semicolons = run_clickhouse_query(&clickhouse, "SELECT 1 AS one;;", true, 10).await?;
    assert_eq!(semicolons["rows"], json!([{ "one": 1 }]));

    let limited =
        run_clickhouse_query(&clickhouse, "SELECT number FROM numbers(10)", true, 3).await?;
    assert_eq!(limited["rowsReturned"], 3);
    assert_eq!(limited["truncated"], true);

    let refused = run_clickhouse_query(
        &clickhouse,
        "CREATE TABLE t (n UInt8) ENGINE = Memory",
        true,
        10,
    )
    .await;
    assert!(refused.is_err_and(|e| e.contains("Turn off read-only mode")));
    let settings_refused = run_clickhouse_query(
        &clickhouse,
        "SELECT 1 SETTINGS max_execution_time = 0",
        true,
        10,
    )
    .await;
    assert!(settings_refused.is_err_and(|e| e.contains("Inline SETTINGS")));
    let created = run_clickhouse_query(
        &clickhouse,
        "CREATE TABLE console_probe (n UInt8) ENGINE = Memory",
        false,
        10,
    )
    .await?;
    assert_eq!(created["message"], "Statement executed successfully.");
    run_clickhouse_query(
        &clickhouse,
        "INSERT INTO console_probe VALUES (7)",
        false,
        10,
    )
    .await?;
    let read = run_clickhouse_query(&clickhouse, "SELECT n FROM console_probe", false, 10).await?;
    assert_eq!(read["rows"], json!([{ "n": 7 }]));
    assert_eq!(read["readOnly"], false);
    let missing =
        run_clickhouse_query(&clickhouse, "SELECT * FROM missing_table_xyz", true, 10).await;
    assert!(missing.is_err_and(|e| e.contains("missing_table_xyz") && !e.starts_with("HTTP ")));
    let bad_write =
        run_clickhouse_query(&clickhouse, "DROP TABLE missing_table_xyz", false, 10).await;
    assert!(bad_write.is_err_and(|e| e.contains("missing_table_xyz")));
    Ok(())
}

#[tokio::test]
async fn a_clickhouse_answer_that_is_not_json_is_an_error_not_an_empty_table() -> TestResult {
    // What answers at ClickHouse's address is not ClickHouse: a proxy's page.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let page = Router::new().fallback(|| async { "<html><body>Sign in to continue</body></html>" });
    tokio::spawn(async move { axum::serve(listener, page).await });
    let proxied = ClickHouseClient::new(ClickHouseConfig::new(&url))?;

    let read = run_clickhouse_query(&proxied, "SELECT 1", true, 10).await;
    assert!(read.is_err(), "{read:?}");
    let pool = closed_pool().await;
    let targets = ConsoleTargets {
        pool: &pool,
        clickhouse: &proxied,
        valkey: None,
    };
    let answered = run_console_query(&targets, "clickhouse", "SELECT 1", true, 10).await;
    assert_eq!(answered["success"], false);
    assert!(answered["error"].as_str().is_some_and(|e| !e.is_empty()));
    assert!(answered.get("rows").is_none());
    Ok(())
}

#[tokio::test]
async fn the_valkey_console_runs_commands_on_a_connection_of_its_own() -> TestResult {
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    let key = format!("ou-test-ee-console-{}", Uuid::new_v4());
    // A server that runs without Valkey, the default, says so.
    assert_eq!(
        run_valkey_commands(None, "PING", true).await,
        Err("This OneUptime runs without Valkey.".to_string())
    );
    assert_eq!(
        run_valkey_commands(Some(&valkey), "# a comment\n\n", true).await,
        Err("No Valkey command provided.".to_string())
    );
    let too_many = "PING\n".repeat(51);
    assert!(run_valkey_commands(Some(&valkey), &too_many, true)
        .await
        .is_err_and(|e| e.starts_with("Too many commands")));

    let read = run_valkey_commands(
        Some(&valkey),
        &format!("PING\nSET {key} v\nFLUSHALL\nMEMORY USAGE {key}\nGET {key}"),
        true,
    )
    .await?;
    assert_eq!(read["engine"], "redis");
    assert_eq!(read["commandsRun"], 5);
    assert_eq!(read["readOnly"], true);
    let results = read["results"].as_array().ok_or("results")?;
    assert_eq!(
        results[0],
        json!({ "command": "PING", "ok": true, "reply": "PONG" })
    );
    assert_eq!(results[1]["ok"], false);
    assert!(results[2]["error"]
        .as_str()
        .is_some_and(|e| e.contains("not allowed")));
    assert_eq!(results[3]["ok"], true);
    assert_eq!(results[4]["reply"], Value::Null);

    let written = run_valkey_commands(
        Some(&valkey),
        &format!("SET {key} \"a b\"\nGET {key}\nHSET {key}:h f 1\nHGETALL {key}:h\nGET\nDEL {key} {key}:h"),
        false,
    )
    .await?;
    let results = written["results"].as_array().ok_or("results")?;
    assert_eq!(results[0]["reply"], "OK");
    assert_eq!(results[1]["reply"], "a b");
    assert_eq!(results[2]["reply"], 1);
    assert_eq!(results[3]["ok"], true);
    assert_eq!(results[4]["ok"], false);
    assert!(results[4]["error"]
        .as_str()
        .is_some_and(|e| e.contains("wrong number of arguments")));
    assert_eq!(results[5]["reply"], 2);

    // A command Valkey holds past the console's timeout (a blocking stream
    // read on the console's own connection) is answered as timed out.
    let timed_out = run_valkey_commands_within(
        Some(&valkey),
        &format!("XREAD BLOCK 3000 STREAMS {key}:stream $\nPING"),
        false,
        Duration::from_millis(200),
    )
    .await?;
    assert_eq!(timed_out["results"][0]["ok"], false);
    assert_eq!(
        timed_out["results"][0]["error"],
        "Valkey command timed out after 200ms"
    );
    assert_eq!(timed_out["commandsRun"], 2);
    let left: Option<String> = valkey.client().get(&key).await?;
    assert_eq!(left, None);
    Ok(())
}

#[tokio::test]
async fn the_valkey_console_says_when_valkey_refuses_or_never_answers_its_connection() -> TestResult
{
    // A Valkey at `maxclients` once the server's own two connections are made
    // refuses the console's.
    let full =
        ValkeyCacheBackend::connect(&fake_valkey::start(2, Info::Answered, Later::Full).await?)
            .await?;
    let refused = run_valkey_commands(Some(&full), "PING", true).await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.contains("max number of clients reached")),
        "{refused:?}"
    );

    // One that never answers the console's connection is given up on within
    // the console's timeout, not fred's own.
    let silent =
        ValkeyCacheBackend::connect(&fake_valkey::start(2, Info::Answered, Later::Silent).await?)
            .await?;
    let started = std::time::Instant::now();
    let unanswered =
        run_valkey_commands_within(Some(&silent), "PING", true, Duration::from_millis(300)).await;
    assert_eq!(
        unanswered,
        Err("Valkey did not accept a connection for the query console in time.".to_string())
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    Ok(())
}

#[tokio::test]
async fn the_health_routes_answer_what_their_pages_parse() -> TestResult {
    let Some((_pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some((ch_db, clickhouse)) = ou_db_ch::testing::fresh_clickhouse().await? else {
        return Ok(());
    };
    let Some(valkey) = valkey().await? else {
        return Ok(());
    };
    seed_queues(&pool).await?;
    let ids = Identities::new();
    let license = license_provider()?;
    let cache: Arc<dyn ServerCache> = Arc::new(valkey);
    let admin = ids.confirmed_master_admin(cache.as_ref()).await?;
    let unconfirmed_admin = ids.session_with_id(
        &Uuid::new_v4().to_string(),
        &Uuid::new_v4().to_string(),
        true,
    )?;
    let app = router(
        pool.clone(),
        clickhouse.clone(),
        Some(cache),
        license.clone(),
        false,
        &ids,
    );

    let (status, overview) = send(&app, "GET", "/overview", &[admin], None).await?;
    assert_eq!(status, StatusCode::OK);
    let summary = &overview["summary"];
    assert_eq!(summary["postgres"]["connected"], true);
    assert!(summary["postgres"]["databaseSizeInBytes"].is_number());
    assert_eq!(summary["clickhouse"], json!({ "connected": true }));
    assert_eq!(summary["redis"]["connected"], true);
    assert!(summary["redis"]["usedMemoryInBytes"].is_number());
    assert!(summary["redis"].get("maxMemoryInBytes").is_some());
    assert_eq!(summary["queues"]["totalQueues"], 13);
    assert_eq!(summary["queues"]["unavailableQueues"], 0);
    assert_eq!(summary["queues"]["overdueQueues"], 1);
    assert_eq!(summary["queues"]["failedJobs"], 4);
    assert_eq!(summary["queues"]["waitingJobs"], 2);

    let (_, queues) = send(&app, "GET", "/queues", &[admin], None).await?;
    assert_eq!(queues["queues"].as_array().map(Vec::len), Some(13));
    assert_eq!(queues["queues"][0]["name"], "Workflow");
    assert_eq!(queues["queues"][1]["name"], "Worker");
    assert_eq!(queues["queues"][1]["waiting"], 2);

    let (_, redis) = send(&app, "GET", "/redis", &[admin], None).await?;
    assert_eq!(redis["connected"], true);
    assert!(redis["connectedClients"].as_f64().is_some_and(|n| n >= 1.0));

    let (status, failed) = send(&app, "GET", "/queues/Worker/failed-jobs", &[admin], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(failed["name"], "Worker");
    assert_eq!(failed["stats"]["failed"], 2);
    assert_eq!(failed["stats"]["waiting"], 2);
    assert_eq!(failed["failedJobs"].as_array().map(Vec::len), Some(2));
    let (status, unknown) = send(&app, "GET", "/queues/worker/failed-jobs", &[admin], None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown["error"], "Unknown queue: worker");
    // The failed jobs cannot be read while their counts can: an error, not an empty list.
    sqlx::query(
        r#"ALTER TABLE "ou_job_dead_letters" RENAME COLUMN "last_error" TO "last_error_gone""#,
    )
    .execute(&pool)
    .await?;
    let (status, _) = send(&app, "GET", "/queues/Worker/failed-jobs", &[admin], None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    sqlx::query(
        r#"ALTER TABLE "ou_job_dead_letters" RENAME COLUMN "last_error_gone" TO "last_error""#,
    )
    .execute(&pool)
    .await?;

    let (_, cluster) = send(&app, "GET", "/clickhouse-cluster", &[admin], None).await?;
    assert_eq!(cluster["connected"], true);
    assert_eq!(cluster["clusterName"], "oneuptime");
    let (_, ingestion) = send(
        &app,
        "GET",
        "/clickhouse-telemetry-ingestion",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(ingestion["tables"].as_array().map(Vec::len), Some(3));
    let (_, by_project) = send(
        &app,
        "GET",
        "/clickhouse-telemetry-ingestion-by-project",
        &[admin],
        None,
    )
    .await?;
    assert_eq!(by_project["connected"], true);
    let (_, postgres) = send(&app, "GET", "/postgres-cluster", &[admin], None).await?;
    assert_eq!(postgres["connected"], true);

    let (unconfirmed_status, unconfirmed_body) = send(
        &app,
        "POST",
        "/query/postgres",
        &[unconfirmed_admin],
        Some(json!({ "query": "SELECT 1 AS one" })),
    )
    .await?;
    assert_eq!(unconfirmed_status, StatusCode::BAD_REQUEST);
    assert_eq!(unconfirmed_body["refusalCode"], "reauthentication_required");

    // Nobody confirmed a session that has no id, or an id no row can have.
    let without_session = ids.master_admin()?;
    let no_such_session = ids.session_with_id(&Uuid::new_v4().to_string(), "not-a-uuid", true)?;
    for (caller, words) in [
        (
            without_session,
            "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it.",
        ),
        (
            no_such_session,
            "Confirm it's you before you make this change, then try again.",
        ),
    ] {
        let (status, refused) = send(
            &app,
            "POST",
            "/query/postgres",
            &[caller],
            Some(json!({ "query": "SELECT 1 AS one" })),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(refused["error"], words);
        assert!(refused.get("rows").is_none());
    }

    // Verify the UserSession SignInAgain DB fallback also satisfies reauthentication
    // when the confirmation cache has no entry for the session.
    let db_reauth_user_id = Uuid::new_v4();
    let db_reauth_session_id = Uuid::new_v4();
    let db_reauth_now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Reauth Admin', 'reauth-admin@audit.test', 'reauth-admin-audit')"#,
    )
    .bind(db_reauth_user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "userId", "refreshToken", "refreshTokenExpiresAt", "additionalInfo")
           VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
    )
    .bind(db_reauth_session_id)
    .bind(db_reauth_now)
    .bind(db_reauth_user_id)
    .bind(format!("rt-{db_reauth_session_id}"))
    .bind(db_reauth_now + ChronoDuration::hours(1))
    .bind(json!({
        "signInMethod": "SAML single sign-on",
        "signInAgain": { "reauthenticatedAt": db_reauth_now.to_rfc3339() }
    }))
    .execute(&pool)
    .await?;
    let db_reauth_admin = ids.session_with_id(
        &db_reauth_user_id.to_string(),
        &db_reauth_session_id.to_string(),
        true,
    )?;
    let (db_reauth_status, db_reauth_answer) = send(
        &app,
        "POST",
        "/query/postgres",
        &[db_reauth_admin],
        Some(json!({ "query": "SELECT 1 AS one", "maxRows": 5 })),
    )
    .await?;
    assert_eq!(db_reauth_status, StatusCode::OK);
    assert_eq!(db_reauth_answer["success"], true);
    assert_eq!(db_reauth_answer["rows"], json!([{ "one": 1 }]));

    let (status, answer) = send(
        &app,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({ "query": "SELECT 1 AS one", "maxRows": 5 })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["success"], true);
    assert_eq!(answer["rows"], json!([{ "one": 1 }]));
    let (_, answer) = send(
        &app,
        "POST",
        "/query/clickhouse",
        &[admin],
        Some(json!({ "query": "SELECT 1 AS one" })),
    )
    .await?;
    assert_eq!(answer["success"], true);
    assert_eq!(answer["rows"], json!([{ "one": 1 }]));
    let (_, answer) = send(
        &app,
        "POST",
        "/query/redis",
        &[admin],
        Some(json!({ "query": "PING", "readOnly": false })),
    )
    .await?;
    assert_eq!(answer["success"], true);
    assert_eq!(answer["readOnly"], false);
    assert_eq!(answer["results"][0]["reply"], "PONG");
    let (status, answer) = send(
        &app,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({ "query": 5 })),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer["success"], false);
    assert_eq!(answer["engine"], "postgres");
    assert_eq!(answer["readOnly"], true);
    assert!(answer["error"].is_string());
    assert!(answer["executionTimeMs"].is_number());
    let (status, answer) = send(&app, "POST", "/query/postgres", &[admin], Some(json!({}))).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["error"], "A query is required.");
    let (status, answer) = send(
        &app,
        "POST",
        "/query/mysql",
        &[admin],
        Some(json!({ "query": "SELECT 1" })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["error"], "Unknown query engine: mysql");

    let cloud = router(
        pool.clone(),
        clickhouse.clone(),
        None,
        license.clone(),
        true,
        &ids,
    );
    let (status, answer) = send(
        &cloud,
        "POST",
        "/query/postgres",
        &[admin],
        Some(json!({ "query": "SELECT 1" })),
    )
    .await?;
    assert_eq!(status, StatusCode::PAYMENT_REQUIRED);
    assert_eq!(answer["error"], QUERY_CONSOLE_NOT_ON_CLOUD_MESSAGE);

    let down = router(
        closed_pool().await,
        unreachable_clickhouse()?,
        None,
        license,
        false,
        &ids,
    );
    let (status, overview) = send(&down, "GET", "/overview", &[admin], None).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(overview["summary"]["postgres"]["connected"], false);
    assert_eq!(overview["summary"]["clickhouse"]["connected"], false);
    assert_eq!(overview["summary"]["redis"]["connected"], false);
    assert_eq!(overview["summary"]["redis"]["configured"], false);
    assert_eq!(overview["summary"]["queues"]["unavailableQueues"], 13);
    let (_, queues) = send(&down, "GET", "/queues", &[admin], None).await?;
    assert!(queues["queues"]
        .as_array()
        .is_some_and(|all| all.len() == 13 && all.iter().all(|q| q["error"] == true)));
    let (status, _) = send(&down, "GET", "/queues/Worker/failed-jobs", &[admin], None).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    let (_, cluster) = send(&down, "GET", "/clickhouse-cluster", &[admin], None).await?;
    assert_eq!(cluster["connected"], false);
    let (_, redis) = send(&down, "GET", "/redis", &[admin], None).await?;
    assert_eq!(redis["connected"], false);
    assert_eq!(redis["configured"], false);
    // Nobody's sign-in is known to be confirmed while neither PostgreSQL nor a Valkey answers.
    let (status, answer) = send(
        &down,
        "POST",
        "/query/redis",
        &[admin],
        Some(json!({ "query": "PING" })),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer["refusalCode"], "reauthentication_required");
    assert_eq!(
        run_valkey_commands(None, "PING", true).await,
        Err("This OneUptime runs without Valkey.".to_string())
    );

    let targets = ConsoleTargets {
        pool: &pool,
        clickhouse: &clickhouse,
        valkey: None,
    };
    assert!(format!("{targets:?}").contains("ConsoleTargets"));
    let answer = run_console_query(&targets, "clickhouse", "SELEC oops", true, 10).await;
    assert_eq!(answer["success"], false);
    drop(ch_db);
    Ok(())
}
