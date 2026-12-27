//! Live integration tests for all 5 production queue consumers:
//! 1. `MarketingEvent` (HMAC-SHA256 webhook delivery + 500 retry + unset no-op)
//! 2. `AuditLogWrite` (write-time `createdAt` stamping into live ClickHouse `AuditLogV2`)
//! 3. `RecordCreatedFollowUp` (`RecordCreatedFollowUp`, `RecordStateChangeFollowUp`, `EpisodeMembersAddedPost` against live PostgreSQL + Valkey)
//! 4. `AIInvestigation` (atomic claim `Queued -> Running -> Completed`, subject-lane exclusion, graceful shutdown hand-back, non-hand-back types)
//! 5. `Telemetry` (staged gzip Valkey `bodyKey` -> live ClickHouse `LogItemV3` + `bodyKey` reclaim; ClickHouse refusal preserves `bodyKey` and sets backpressure)

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::post;
use axum::Router;
use chrono::{Duration as ChronoDuration, NaiveDateTime, Utc};
use flate2::write::GzEncoder;
use flate2::Compression;
use fred::interfaces::{KeysInterface, LuaInterface};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::schema::{apply_clickhouse_baseline, ClickHouseBaseline, ClusterTarget};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, ClickHouseError, InsertCompression};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::is_last_attempt;
use ou_jobs::{EnqueueJob, NackOutcome};
use ou_runtime::job_places::JobPlaces;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, encode_metrics_protobuf, encode_traces_protobuf, AnyValue, KeyValue,
    NumberDataPoint, NumberValue, OtlpLogRecord, OtlpLogsRequest, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpTracesRequest, ResourceLogs, ResourceMetrics,
    ResourceSpans, ScopeLogs, ScopeMetrics, ScopeSpans,
};
use ou_testkit::{TestClickHouseDatabase, VALKEY_URL_VAR};
use ou_workers::consumers::ai_investigation::{
    hand_back_ai_run, has_active_subject_lane_run, is_hand_back_allowed,
    AI_INVESTIGATION_NOT_REGISTERED_MESSAGE, RUN_AI_INVESTIGATION_JOB_NAME,
};
use ou_workers::consumers::audit_log_write::{
    audit_log_write_job, store_audit_log_entries, AuditLogWriteConsumer, AUDIT_LOG_WRITE_JOB_NAME,
};
use ou_workers::consumers::marketing_event::sign_marketing_webhook_body;
use ou_workers::consumers::record_created_follow_up::{
    EPISODE_MEMBERS_ADDED_POST_JOB, RECORD_CHANGED_PAGING_JOB, RECORD_CREATED_FOLLOW_UP_JOB,
    RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
};
use ou_workers::consumers::{record_created_follow_up, CONSUMER_QUEUES};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
    NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    register_queue_consumers, ExecutorDeps, JobProcessOutcome, NamedJobRequest, PgQueueBackend,
    RecordOnCallPolicyStarter, WorkerConfig, WorkerRuntime, TELEMETRY_INSERT_BACKPRESSURE_KEY,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use uuid::{NoContext, Timestamp, Uuid};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TEST_CH_CLUSTER: &str = "oneuptime";

fn make_deps(pool: &PgPool, env: EnvSource) -> (ExecutorDeps, Arc<LocalCacheBackend>) {
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), service, cache.clone()).with_env(env);
    (deps, cache)
}

async fn make_runtime(
    pool: Option<&PgPool>,
    env: &EnvSource,
) -> Result<WorkerRuntime, Box<dyn std::error::Error>> {
    let config = WorkerConfig::from_env(env);
    let runtime = match pool {
        Some(pg) => {
            let queue_backend = Arc::new(PgQueueBackend::new(pg.clone()));
            queue_backend.ensure_schema().await?;
            let cache = Arc::new(LocalCacheBackend::new(1_000));
            let lease_store = Arc::new(InMemoryCronLeaseStore::new());
            let process_registry = Arc::new(InMemoryProcessRegistry::new());
            let run_recorder = Arc::new(InMemoryRunRecorder::new());
            let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
            let owner_dispatcher =
                Arc::new(OwnerNotificationDispatcher::with_default_jobs(probe_runner));
            WorkerRuntime::new(
                config,
                queue_backend,
                lease_store,
                cache,
                process_registry,
                run_recorder,
                owner_dispatcher,
            )
        }
        None => WorkerRuntime::in_memory(config),
    };
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    Ok(runtime)
}

async fn fresh_clickhouse(
) -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, Box<dyn std::error::Error>> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let mut cfg = ClickHouseConfig::new(db.server().base_url.clone());
    cfg.database = db.database().to_string();
    cfg.username = db.server().username.clone();
    cfg.password = db.server().password.clone();
    let client = ClickHouseClient::new(cfg)?;
    let target = ClusterTarget::new(db.database(), TEST_CH_CLUSTER, None)?;
    apply_clickhouse_baseline(&client, ClickHouseBaseline::embedded()?, &target).await?;
    Ok(Some((db, client)))
}

async fn connect_valkey() -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn std::error::Error>> {
    let Some(url) = ou_testkit::service_url(VALKEY_URL_VAR)? else {
        return Ok(None);
    };
    let backend = ValkeyCacheBackend::connect(&url).await?;
    Ok(Some(Arc::new(backend)))
}

fn gzip_bytes(input: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(input)?;
    Ok(encoder.finish()?)
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Queue Consumer Test', $2)"#,
    )
    .bind(id)
    .bind(format!("q-test-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

#[derive(Debug, Clone)]
struct CapturedWebhook {
    content_type: Option<String>,
    signature: Option<String>,
    event_id: Option<String>,
    event_type: Option<String>,
    body: String,
}

#[derive(Debug)]
struct WebhookServerState {
    fail_with_500: AtomicBool,
    requests: Mutex<Vec<CapturedWebhook>>,
}

async fn webhook_handler(
    State(state): State<Arc<WebhookServerState>>,
    headers: HeaderMap,
    body: Bytes,
) -> (StatusCode, String) {
    let header_str = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    state.requests.lock().push(CapturedWebhook {
        content_type: header_str("content-type"),
        signature: header_str("x-oneuptime-signature-256"),
        event_id: header_str("x-oneuptime-event-id"),
        event_type: header_str("x-oneuptime-event-type"),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    if state.fail_with_500.load(Ordering::SeqCst) {
        (StatusCode::INTERNAL_SERVER_ERROR, "upstream error".into())
    } else {
        (StatusCode::OK, "ok".into())
    }
}

#[tokio::test]
async fn register_queue_consumers_enables_all_six_queues() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let runtime = make_runtime(None, &env).await?;

    register_queue_consumers(&runtime, &deps);

    let driven = runtime.driven_queues();
    for queue in CONSUMER_QUEUES {
        assert!(
            driven.contains(&queue),
            "register_queue_consumers must add {queue} to driven_queues"
        );
    }
    Ok(())
}

#[tokio::test]
async fn marketing_event_consumer_signs_hmac_retries_on_500_and_noops_when_unset() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;

    // Start real local HTTP webhook server.
    let state = Arc::new(WebhookServerState {
        fail_with_500: AtomicBool::new(false),
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/hook", post(webhook_handler))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
    let server_handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
    });

    let secret = "whsec_test_marketing_secret_12345";
    let url = format!("http://{addr}/hook");
    let env = EnvSource::from_pairs([
        ("WORKER_QUEUES", "all"),
        ("MARKETING_WEBHOOK_URL", url.as_str()),
        ("MARKETING_WEBHOOK_SECRET", secret),
    ]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&runtime, &deps);

    // 1. Raw event payload WITHOUT explicit `jobName` (exercises queue-level dispatch fallback).
    let event_payload = json!({
        "eventId": "evt_1001",
        "eventType": "user.signed_up",
        "email": "alice@example.com",
    });
    let mut job1 = EnqueueJob::new(QueueName::MarketingEvent.as_str(), event_payload);
    job1.max_attempts = 5;
    runtime.queue_backend().enqueue(&job1).await?;

    let outcome1 = runtime
        .process_next_job(QueueName::MarketingEvent)
        .await?
        .ok_or("expected MarketingEvent job 1")?;
    assert!(
        matches!(
            outcome1,
            JobProcessOutcome::OneOff {
                succeeded: true,
                nack: None,
                ..
            }
        ),
        "expected success on 200 webhook, got {outcome1:?}"
    );

    // 2. Named job payload with event type as `jobName` (also falls back cleanly to queue consumer).
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::MarketingEvent,
            "user.verified_email",
            json!({
                "eventId": "evt_1002",
                "eventType": "user.verified_email",
                "userId": "u_42",
            }),
        ))
        .await?;
    let outcome2 = runtime
        .process_next_job(QueueName::MarketingEvent)
        .await?
        .ok_or("expected MarketingEvent job 2")?;
    assert!(matches!(
        outcome2,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    {
        let reqs = state.requests.lock();
        assert_eq!(reqs.len(), 2);
        for (req, expected_id, expected_type) in [
            (&reqs[0], "evt_1001", "user.signed_up"),
            (&reqs[1], "evt_1002", "user.verified_email"),
        ] {
            assert_eq!(req.content_type.as_deref(), Some("application/json"));
            assert_eq!(req.event_id.as_deref(), Some(expected_id));
            assert_eq!(req.event_type.as_deref(), Some(expected_type));
            let expected_sig = sign_marketing_webhook_body(secret, &req.body)?;
            assert_eq!(req.signature.as_deref(), Some(expected_sig.as_str()));
        }
    }

    // 3. HTTP 500 triggers ScheduledRetry.
    state.fail_with_500.store(true, Ordering::SeqCst);
    let mut job3 = EnqueueJob::new(
        QueueName::MarketingEvent.as_str(),
        json!({
            "eventId": "evt_500",
            "eventType": "user.upgraded",
        }),
    );
    job3.max_attempts = 5;
    runtime.queue_backend().enqueue(&job3).await?;

    let outcome3 = runtime
        .process_next_job(QueueName::MarketingEvent)
        .await?
        .ok_or("expected MarketingEvent job 3")?;
    assert!(
        matches!(
            outcome3,
            JobProcessOutcome::OneOff {
                succeeded: false,
                nack: Some(NackOutcome::ScheduledRetry { .. }),
                ..
            }
        ),
        "expected ScheduledRetry on HTTP 500, got {outcome3:?}"
    );

    // 4. Unset MARKETING_WEBHOOK_URL/SECRET no-ops cleanly without hitting HTTP.
    let before_hits = state.requests.lock().len();
    let empty_env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (noop_deps, _cache2) = make_deps(&pool, empty_env.clone());
    let noop_runtime = make_runtime(None, &empty_env).await?;
    register_queue_consumers(&noop_runtime, &noop_deps);
    noop_runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::MarketingEvent.as_str(),
            json!({ "eventId": "evt_noop", "eventType": "user.signed_up" }),
        ))
        .await?;
    let noop_outcome = noop_runtime
        .process_next_job(QueueName::MarketingEvent)
        .await?
        .ok_or("expected noop MarketingEvent job")?;
    assert!(matches!(
        noop_outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));
    assert_eq!(state.requests.lock().len(), before_hits);

    let _ = shutdown_tx.send(());
    let _ = server_handle.await;
    Ok(())
}

#[tokio::test]
async fn audit_log_write_consumer_stamps_created_at_and_retries_on_ch_failure() -> TestResult {
    ou_testkit::trace_everything();
    let (_ch_db, ch_client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let deps = deps.with_clickhouse(ch_client.clone());

    let runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&runtime, &deps);

    let project_id = Uuid::new_v4().to_string();
    let resource_id = Uuid::new_v4().to_string();
    let before_ts = Utc::now().timestamp();

    // 1. Named job with stale 2020 `createdAt` -> must be overwritten with write-time UTC.
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::AuditLogWrite,
            AUDIT_LOG_WRITE_JOB_NAME,
            json!({
                "rows": [
                    {
                        "projectId": project_id,
                        "resourceType": "Incident",
                        "resourceId": resource_id,
                        "action": "Create",
                        "changes": [{"field": "title", "newValue": "Outage"}],
                        "createdAt": "2020-01-01 00:00:00"
                    }
                ]
            }),
        ))
        .await?;

    let outcome = runtime
        .process_next_job(QueueName::AuditLogWrite)
        .await?
        .ok_or("expected AuditLogWrite job")?;
    assert!(
        matches!(
            outcome,
            JobProcessOutcome::OneOff {
                succeeded: true,
                nack: None,
                ..
            }
        ),
        "expected AuditLogWrite success, got {outcome:?}"
    );

    let after_ts = Utc::now().timestamp();
    let query_out = ch_client
        .execute(&format!(
            "SELECT resourceType, resourceId, action, toUnixTimestamp(createdAt) AS ts \
             FROM AuditLogV2 WHERE projectId = '{project_id}' FORMAT JSONEachRow"
        ))
        .await?;
    let row_line = query_out
        .lines()
        .find(|l| !l.trim().is_empty())
        .ok_or("expected inserted AuditLogV2 row")?;
    let parsed: Value = serde_json::from_str(row_line)?;
    assert_eq!(
        parsed.get("resourceType").and_then(Value::as_str),
        Some("Incident")
    );
    assert_eq!(
        parsed.get("resourceId").and_then(Value::as_str),
        Some(resource_id.as_str())
    );
    assert_eq!(parsed.get("action").and_then(Value::as_str), Some("Create"));
    let stored_ts = parsed
        .get("ts")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .ok_or("missing createdAt unix timestamp")?;
    assert!(
        stored_ts >= before_ts - 5 && stored_ts <= after_ts + 5,
        "expected write-time createdAt in [{}, {}], got {stored_ts}",
        before_ts - 5,
        after_ts + 5
    );

    // 2. Empty rows succeeds cleanly without error.
    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::AuditLogWrite.as_str(),
            json!({ "rows": [] }),
        ))
        .await?;
    let empty_outcome = runtime
        .process_next_job(QueueName::AuditLogWrite)
        .await?
        .ok_or("expected empty AuditLogWrite job")?;
    assert!(matches!(
        empty_outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    // 3. Unreachable ClickHouse triggers retry (preserves failed rows).
    let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let (bad_deps, _c2) = make_deps(&pool, env.clone());
    let bad_deps = bad_deps.with_clickhouse(bad_ch);
    let bad_runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&bad_runtime, &bad_deps);
    let mut retry_job = EnqueueJob::new(
        QueueName::AuditLogWrite.as_str(),
        json!({
            "rows": [{ "projectId": project_id, "resourceType": "Alert", "resourceId": "a1", "action": "Update" }]
        }),
    );
    retry_job.max_attempts = 5;
    bad_runtime.queue_backend().enqueue(&retry_job).await?;
    let retry_outcome = bad_runtime
        .process_next_job(QueueName::AuditLogWrite)
        .await?
        .ok_or("expected retry AuditLogWrite job")?;
    assert!(
        matches!(
            retry_outcome,
            JobProcessOutcome::OneOff {
                succeeded: false,
                nack: Some(NackOutcome::ScheduledRetry { .. }),
                ..
            }
        ),
        "expected ScheduledRetry on CH outage, got {retry_outcome:?}"
    );
    Ok(())
}

/// The way to a ClickHouse that carries out what it is sent and answers too late for whoever sent
/// it: everything is passed on to `clickhouse`, and its answers are kept.
async fn way_without_answers(clickhouse: &str) -> std::io::Result<String> {
    let clickhouse = clickhouse.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut sender, _)) = listener.accept().await {
            let clickhouse = clickhouse.clone();
            tokio::spawn(async move {
                let mut server = TcpStream::connect(clickhouse).await?;
                let (mut sent, _unanswered) = sender.split();
                let (mut answers, mut passed_on) = server.split();
                let mut nowhere = tokio::io::sink();
                tokio::try_join!(
                    tokio::io::copy(&mut sent, &mut passed_on),
                    tokio::io::copy(&mut answers, &mut nowhere),
                )
            });
        }
    });
    Ok(url)
}

/// An audit log entry is stored once, however often its job is tried (#17261): by a worker that
/// gave up on an insert ClickHouse carried out all the same, and by one that tries entries of
/// which ClickHouse forgot the insert, or that a person queued again days later.
#[tokio::test]
async fn an_audit_log_entry_tried_again_is_stored_once() -> TestResult {
    let (ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["AuditLogV2"]).await?);
    let server = ch_db.server();
    let answers_too_late = ClickHouseClient::new(ClickHouseConfig {
        database: ch_db.database().to_string(),
        username: server.username.clone(),
        password: server.password.clone(),
        request_timeout: Duration::from_secs(2),
        ..ClickHouseConfig::new(way_without_answers(&server.base_url).await?)
    })?;

    let project_id = Uuid::new_v4();
    let entry = |id: Uuid| {
        json!({
            "_id": id,
            "projectId": project_id,
            "resourceType": "Label",
            "resourceId": id,
            "action": "Create",
            "changes": "[]",
        })
    };
    // One try of a job that holds `entries`, by a worker.
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let try_to_store = async |clickhouse: &ClickHouseClient, entries: &[Value], attempt: i32| {
        let job = audit_log_write_job(entries);
        let (deps, _cache) = make_deps(&pool, EnvSource::default());
        let context = WorkerJobContext::new(
            AUDIT_LOG_WRITE_JOB_NAME,
            QueueName::AuditLogWrite,
            job.payload,
            JobDeadline::none(),
        );
        AuditLogWriteConsumer::new(deps.with_clickhouse(clickhouse.clone()))
            .run(context.with_attempt(attempt, job.max_attempts))
            .await
    };
    // Entries of a job whose insert ClickHouse no longer knows by its token.
    let store_unknown = async |entry: Value| {
        let mut stored = entry;
        stored["createdAt"] = json!(Utc::now().format("%Y-%m-%d %H:%M:%S").to_string());
        stored["retentionDate"] = json!("2100-01-01 00:00:00");
        clickhouse
            .insert_json_each_row_bytes("AuditLogV2", stored.to_string().as_bytes())
            .await
    };
    let is_stored_once = async |ids: &[Uuid]| -> Result<bool, ClickHouseError> {
        let stored: Vec<Value> = clickhouse
            .query_json_rows("SELECT _id FROM AuditLogV2 ORDER BY _id")
            .await?;
        let stored: Vec<&str> = stored
            .iter()
            .filter_map(|row| row["_id"].as_str())
            .collect();
        let mut ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        ids.sort();
        Ok(stored == ids)
    };

    // The worker hears nothing of its insert, and ClickHouse carries it out.
    let [first, second] = [Uuid::now_v7(), Uuid::now_v7()];
    let entries = [entry(first), entry(second)];
    let unheard = try_to_store(&answers_too_late, &entries, 1).await;
    assert!(
        matches!(
            unheard,
            Err(HandlerError::Failed(_) | HandlerError::Caused { .. })
        ),
        "{unheard:?}"
    );
    let mut waits = 0;
    while !is_stored_once(&[first, second]).await? {
        waits += 1;
        assert!(waits < 200, "ClickHouse never got the entries");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The next try sends them again, as it did not see them there: ClickHouse knows the insert.
    try_to_store(&clickhouse, &entries, 1).await?;
    assert!(is_stored_once(&[first, second]).await?);
    // And one that looks for them first has nothing left to do.
    try_to_store(&clickhouse, &entries, 2).await?;
    assert!(is_stored_once(&[first, second]).await?);

    // Only one of a job's entries is there: a later try stores the other.
    let [there, missing] = [Uuid::now_v7(), Uuid::now_v7()];
    store_unknown(entry(there)).await?;
    try_to_store(&clickhouse, &[entry(there), entry(missing)], 2).await?;
    assert!(is_stored_once(&[first, second, there, missing]).await?);

    // A job that was given up on, and that a person queues again, begins at its first try.
    let two_hours_ago = u64::try_from(Utc::now().timestamp())? - 2 * 60 * 60;
    let old = Uuid::new_v7(Timestamp::from_unix(NoContext, two_hours_ago, 0));
    store_unknown(entry(old)).await?;
    try_to_store(&clickhouse, &[entry(old)], 1).await?;
    assert!(is_stored_once(&[old, first, second, there, missing]).await?);
    Ok(())
}

/// While ClickHouse does not answer, the jobs that store audit log entries keep no place from
/// those that page people (#17261, #17097): neither the ones it was asked by, to store entries or
/// to say which are there, nor the ones that wait for a connection to it.
#[tokio::test]
async fn entries_that_wait_for_clickhouse_take_no_place_of_other_jobs() -> TestResult {
    // Takes what it is sent, and says nothing.
    let silent = TcpListener::bind("127.0.0.1:0").await?;
    let clickhouse = ClickHouseClient::new(ClickHouseConfig {
        max_open_connections: 1,
        ingest_max_open_connections: 1,
        ..ClickHouseConfig::new(format!("http://{}", silent.local_addr()?))
    })?;
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let places = Arc::new(JobPlaces::new(4, &[]));
    let queue = QueueName::AuditLogWrite;
    let mut jobs = JoinSet::new();
    // A later try first looks which of its entries are there.
    for attempt in [1, 1, 2, 2] {
        let entry = json!({ "_id": Uuid::now_v7(), "projectId": Uuid::new_v4() });
        let job = audit_log_write_job(&[entry]);
        let deadline = JobDeadline::none();
        let context = WorkerJobContext::new(AUDIT_LOG_WRITE_JOB_NAME, queue, job.payload, deadline)
            .with_attempt(attempt, job.max_attempts);
        let (deps, _cache) = make_deps(&pool, EnvSource::default());
        let consumer = AuditLogWriteConsumer::new(deps.with_clickhouse(clickhouse.clone()));
        let place = places.take(queue.as_str()).await;
        jobs.spawn(place.hold_while(async move { consumer.run(context).await }));
    }
    assert_eq!(places.snapshot().running, 4);

    let mut waits = 0;
    while places.snapshot().running > 0 {
        waits += 1;
        assert!(waits < 200, "{places:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(jobs.try_join_next().is_none(), "a job is done");
    Ok(())
}

/// Whoever reads the audit log on from the last entry they read passes over none (#20441): an
/// entry is timed when its insert goes out, however long it waited for a connection to ClickHouse,
/// and the insert ends within half a minute, with its entries on every shard.
#[tokio::test]
async fn an_entry_is_timed_when_its_insert_goes_out() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let clickhouse = ClickHouseClient::new(ClickHouseConfig {
        ingest_max_open_connections: 1,
        insert_compression: InsertCompression::None,
        ..ClickHouseConfig::new(format!("http://{}", listener.local_addr()?))
    })?;
    let (answered, mut inserts) = mpsc::unbounded_channel();
    let answer = move |uri: Uri, rows: String| {
        let answered = answered.clone();
        async move {
            if uri.to_string().contains("LogItemV3") {
                tokio::time::sleep(Duration::from_millis(2_500)).await;
            }
            let _ = answered.send((Utc::now(), uri.to_string(), rows));
        }
    };
    let server =
        tokio::spawn(async move { axum::serve(listener, Router::new().fallback(answer)).await });

    let entry = json!({ "_id": Uuid::now_v7(), "projectId": Uuid::new_v4() });
    let payload = audit_log_write_job(&[entry]).payload;
    let (logs, entries) = tokio::join!(
        clickhouse.insert_json_each_row_bytes("LogItemV3", b"{}\n"),
        store_audit_log_entries(&clickhouse, &payload, 1),
    );
    logs?;
    entries?;
    server.abort();
    let (waited_until, logs, _) = inserts.recv().await.ok_or("no insert")?;
    assert!(logs.contains("LogItemV3"), "{logs}");
    let (_, insert, rows) = inserts.recv().await.ok_or("no insert of the entry")?;
    let row: Value = serde_json::from_str(rows.trim())?;
    let stored_at = row["createdAt"].as_str().ok_or("no time")?;
    let stored_at = NaiveDateTime::parse_from_str(stored_at, "%Y-%m-%d %H:%M:%S")?.and_utc();
    assert!(
        stored_at.timestamp() >= waited_until.timestamp(),
        "{stored_at} before {waited_until}"
    );
    for setting in ["max_execution_time=30", "distributed_foreground_insert=1"] {
        assert!(insert.contains(setting), "{insert}");
    }
    Ok(())
}

#[tokio::test]
async fn record_created_follow_up_consumer_handles_all_three_job_types() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);

    struct RecordingOnCallStarter {
        /// Each with whether it was the last attempt.
        calls: Mutex<Vec<(String, Uuid, Uuid, bool)>>,
        drawn: Mutex<Vec<(String, Uuid)>>,
    }

    #[async_trait]
    impl RecordOnCallPolicyStarter for RecordingOnCallStarter {
        async fn start_policies_for_record(
            &self,
            record_type: &str,
            project_id: Uuid,
            record_id: Uuid,
        ) -> Result<(), String> {
            self.calls.lock().push((
                record_type.to_string(),
                project_id,
                record_id,
                is_last_attempt(),
            ));
            Ok(())
        }

        async fn draw_runs_of_record(
            &self,
            record_type: &str,
            record_id: Uuid,
        ) -> Result<(), String> {
            self.drawn.lock().push((record_type.to_string(), record_id));
            Ok(())
        }

        async fn is_paged_by_episode(&self, _: Uuid, _: Uuid) -> Result<bool, String> {
            Ok(false)
        }

        async fn leave_paging_to_episode(&self, _: Uuid, _: Uuid) -> Result<(), String> {
            Ok(())
        }

        async fn page_for_change(&self, _: &Value) -> Result<(), String> {
            Ok(())
        }

        async fn go_on_with_declared_alerts(&self, _: &Value) -> Result<(), String> {
            Ok(())
        }
    }

    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let starter = Arc::new(RecordingOnCallStarter {
        calls: Mutex::new(Vec::new()),
        drawn: Mutex::new(Vec::new()),
    });
    let deps_without_starter = deps.clone().with_valkey(Arc::clone(&valkey));
    let deps = deps
        .with_valkey(Arc::clone(&valkey))
        .with_on_call_policy_starter(Arc::clone(&starter) as Arc<dyn RecordOnCallPolicyStarter>);
    let runtime = make_runtime(Some(&pool), &env).await?;
    register_queue_consumers(&runtime, &deps_without_starter);

    let project_id = seed_project(&pool).await?;
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Database Failover', $3, $4, $5)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    // 1. RecordCreatedFollowUp
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::RecordCreatedFollowUp,
            RECORD_CREATED_FOLLOW_UP_JOB,
            json!({ "recordType": "Incident", "recordId": incident_id.to_string() }),
        ))
        .await?;
    let o1 = runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?
        .ok_or("expected RecordCreatedFollowUp job")?;
    assert!(matches!(
        o1,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let timelines: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentStateTimeline" WHERE "incidentId" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(timelines, 1);

    let created_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'IncidentCreated'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(created_feeds, 1);

    // Without a wired on-call starter, the consumer must NOT falsely stamp
    // `onCallPoliciesStartedAt` (#14413).
    let started_at_present: bool = sqlx::query_scalar(
        r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert!(!started_at_present);

    // Once the on-call policy starter is wired, RecordCreatedFollowUp invokes it
    // with the real `(record_type, project_id, record_id)`.
    register_queue_consumers(&runtime, &deps);
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::RecordCreatedFollowUp,
            RECORD_CREATED_FOLLOW_UP_JOB,
            json!({ "recordType": "Incident", "recordId": incident_id.to_string() }),
        ))
        .await?;
    let o1b = runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?
        .ok_or("expected second RecordCreatedFollowUp job")?;
    assert!(matches!(
        o1b,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));
    let started = |is_last| ("Incident".to_string(), project_id, incident_id, is_last);
    assert_eq!(*starter.calls.lock(), [started(false)]);
    let last = WorkerJobContext::new(
        RECORD_CREATED_FOLLOW_UP_JOB,
        QueueName::RecordCreatedFollowUp,
        json!({ "recordType": "Incident", "recordId": incident_id.to_string() }),
        JobDeadline::none(),
    )
    .with_attempt(3, 3);
    let kind = record_created_follow_up::FollowUpHandlerKind::RecordCreated;
    record_created_follow_up::RecordCreatedFollowUpConsumer::new(deps.clone(), kind)
        .run(last)
        .await?;
    assert_eq!(*starter.calls.lock(), [started(false), started(true)]);
    // The messages of its runs waited for the one that says what the incident is (#17047).
    let drawn = ("Incident".to_string(), incident_id);
    assert_eq!(*starter.drawn.lock(), [drawn.clone(), drawn]);

    // 2. RecordStateChangeFollowUp
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::RecordCreatedFollowUp,
            RECORD_STATE_CHANGE_FOLLOW_UP_JOB,
            json!({
                "recordType": "Incident",
                "recordId": incident_id.to_string(),
                "projectId": project_id.to_string(),
                "post": {
                    "feedInfoInMarkdown": "State changed to **Resolved**.",
                    "displayColor": "#00cc66"
                }
            }),
        ))
        .await?;
    let o2 = runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?
        .ok_or("expected RecordStateChangeFollowUp job")?;
    assert!(matches!(
        o2,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let state_feeds: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'IncidentStateChanged'"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(state_feeds, 1);

    // 3. EpisodeMembersAddedPost with real Valkey sorted-set line draining
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    let episode_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'Triggered', '#ff0000', 1)"#,
    )
    .bind(alert_state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', 'high', '#ff6600', 1)"#,
    )
    .bind(alert_sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertEpisode"
           ("_id", "version", "projectId", "title", "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'Burst Episode', $3, $4)"#,
    )
    .bind(episode_id)
    .bind(project_id)
    .bind(alert_state_id)
    .bind(alert_sev_id)
    .execute(&pool)
    .await?;

    // Two alerts added at once wait in the episode's line; an id that names no alert is left out.
    let mut alert_ids = Vec::new();
    for (number, title) in [(1, "Disk full"), (2, "CPU high")] {
        let alert_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "currentAlertStateId",
                   "alertSeverityId", "alertNumber", "alertNumberWithPrefix")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .bind(title)
        .bind(alert_state_id)
        .bind(alert_sev_id)
        .bind(number)
        .bind(format!("AL-{number}"))
        .execute(&pool)
        .await?;
        alert_ids.push(alert_id.to_string());
    }
    let line_key = format!(
        "episode-members-added-post:line:Alert:{}",
        episode_id.to_string().to_lowercase()
    );
    let _: i64 = valkey
        .client()
        .eval(
            "return redis.call('ZADD', KEYS[1], 1, ARGV[1], 2, ARGV[2], 3, ARGV[3])",
            vec![line_key.as_str()],
            vec![alert_ids[0].as_str(), alert_ids[1].as_str(), "not-an-alert"],
        )
        .await?;

    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::RecordCreatedFollowUp,
            EPISODE_MEMBERS_ADDED_POST_JOB,
            json!({
                "memberType": "Alert",
                "episodeId": episode_id.to_string(),
            }),
        ))
        .await?;
    let o3 = runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?
        .ok_or("expected EpisodeMembersAddedPost job")?;
    assert!(matches!(
        o3,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let ep_feed: String = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "AlertEpisodeFeed"
           WHERE "alertEpisodeId" = $1 AND "alertEpisodeFeedEventType" = 'AlertAdded'"#,
    )
    .bind(episode_id)
    .fetch_one(&pool)
    .await?;
    // Node's words: the alerts, each by its number and title.
    assert_eq!(
        ep_feed,
        "**2 alerts** added to episode:\n\n- **Alert AL-1**: Disk full\n- **Alert AL-2**: CPU high"
    );

    // When the alerts were added is the members' to write as they are created, as in Node.

    let remaining: Vec<String> = valkey
        .client()
        .eval(
            "return redis.call('ZRANGE', KEYS[1], 0, -1)",
            vec![line_key.as_str()],
            Vec::<&str>::new(),
        )
        .await?;
    assert!(
        remaining.is_empty(),
        "expected Valkey line key to be drained"
    );
    let _: i64 = valkey.client().del(&line_key).await?;
    Ok(())
}

/// Work that takes ten minutes.
#[derive(Debug, Default)]
struct TenMinutes {
    begun: AtomicUsize,
    done: AtomicUsize,
}

#[async_trait]
impl WorkerJobHandler for TenMinutes {
    async fn run(&self, _: WorkerJobContext) -> Result<(), HandlerError> {
        self.begun.fetch_add(1, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(10 * 60)).await;
        self.done.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

/// The lock of its queue is no time limit of a job: pages that take long to start are not cut off
/// in the middle and started again (#18239).
#[tokio::test(start_paused = true)]
async fn a_follow_up_that_takes_ten_minutes_is_done_once() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&runtime, &deps);
    // In the place of the pages, with the time limit they have.
    let work = Arc::new(TenMinutes::default());
    runtime.dictionary().register_handler(
        RECORD_CHANGED_PAGING_JOB,
        None,
        Arc::clone(&work) as Arc<dyn WorkerJobHandler>,
    );
    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::RecordCreatedFollowUp,
            RECORD_CHANGED_PAGING_JOB,
            json!({}),
        ))
        .await?;

    let outcome = runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?;

    assert!(
        matches!(
            outcome,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ),
        "{outcome:?}"
    );
    let counts = [&work.begun, &work.done].map(|count| count.load(Ordering::SeqCst));
    assert_eq!(counts, [1, 1]);
    assert!(runtime
        .process_next_job(QueueName::RecordCreatedFollowUp)
        .await?
        .is_none());
    Ok(())
}

#[tokio::test]
async fn ai_investigation_consumer_claims_enforces_subject_lane_and_hands_back_on_shutdown(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);

    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let (deps, _cache) = make_deps(&pool, env.clone());
    let runtime = Arc::new(make_runtime(Some(&pool), &env).await?);
    register_queue_consumers(&runtime, &deps);

    let project_id = seed_project(&pool).await?;
    let state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Investigating', 'investigating', '#ff0000', 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident"
           ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Latency Spike', $3, $4, $5)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    // 1. Default `AiInvestigationConsumer` fails closed when `ou-ai` is not wired:
    //    rejects the job with `AI_INVESTIGATION_NOT_REGISTERED_MESSAGE` and NEVER
    //    falsely marks the `AIRun` row `Completed` or writes `RunStarted` (#16420).
    let run1_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "attemptCount", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'Investigation', 'Queued', 0, $3)"#,
    )
    .bind(run1_id)
    .bind(project_id)
    .bind(incident_id)
    .execute(&pool)
    .await?;

    runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::AIInvestigation,
            RUN_AI_INVESTIGATION_JOB_NAME,
            json!({ "runId": run1_id.to_string() }),
        ))
        .await?;
    let res1 = runtime
        .process_next_job(QueueName::AIInvestigation)
        .await?
        .ok_or("expected AIInvestigation run 1")?;
    assert!(
        matches!(
            res1,
            JobProcessOutcome::OneOff {
                succeeded: false,
                ..
            }
        ),
        "default AiInvestigationConsumer must fail closed, got {res1:?}"
    );
    let last_err: Option<String> = sqlx::query_scalar(
        r#"SELECT "last_error" FROM "ou_jobs" WHERE "queue" = 'AIInvestigation' ORDER BY "id" DESC LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        last_err
            .as_deref()
            .is_some_and(|e| e.contains(AI_INVESTIGATION_NOT_REGISTERED_MESSAGE)),
        "unexpected error: {last_err:?}"
    );

    let r1 = sqlx::query(r#"SELECT "status", "attemptCount" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(run1_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(r1.try_get::<String, _>("status")?, "Queued");
    assert_eq!(r1.try_get::<i32, _>("attemptCount")?, 0);

    let event_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRunEvent" WHERE "aiRunId" = $1"#)
            .bind(run1_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(event_count, 0);

    // 2. Public subject-lane exclusion helper (`has_active_subject_lane_run`).
    let active_run_id = Uuid::new_v4();
    let blocked_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "attemptCount", "triggeredByIncidentId")
           VALUES ($1, 1, $2, 'Investigation', 'Running', 1, $3),
                  ($4, 1, $2, 'Investigation', 'Queued', 0, $3)"#,
    )
    .bind(active_run_id)
    .bind(project_id)
    .bind(incident_id)
    .bind(blocked_run_id)
    .execute(&pool)
    .await?;

    assert!(
        has_active_subject_lane_run(&pool, blocked_run_id, Some(incident_id), None, None, None)
            .await?
    );
    assert!(
        !has_active_subject_lane_run(&pool, active_run_id, Some(incident_id), None, None, None)
            .await?
    );
    assert!(!has_active_subject_lane_run(&pool, blocked_run_id, None, None, None, None).await?);

    // 3. RemediationExecution and SecurityCaseResponse are NEVER handed back.
    assert!(!is_hand_back_allowed("RemediationExecution"));
    assert!(!is_hand_back_allowed("SecurityCaseResponse"));
    assert!(is_hand_back_allowed("Investigation"));

    let rem_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "attemptCount")
           VALUES ($1, 1, $2, 'RemediationExecution', 'Running', 1)"#,
    )
    .bind(rem_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(!hand_back_ai_run(&pool, rem_run_id, 1, "RemediationExecution").await?);
    let rem_status: String = sqlx::query_scalar(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
        .bind(rem_run_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(rem_status, "Running");

    // 4. `hand_back_ai_run` hands a Running `Investigation` back to `Queued` with incremented `handedBackCount`.
    let handback_run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun"
           ("_id", "version", "projectId", "runType", "status", "attemptCount", "handedBackCount")
           VALUES ($1, 1, $2, 'Investigation', 'Running', 1, 0)"#,
    )
    .bind(handback_run_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(hand_back_ai_run(&pool, handback_run_id, 1, "Investigation").await?);

    let handed = sqlx::query(
        r#"SELECT "status", "handedBackCount", "attemptCount", "errorMessage"
             FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(handback_run_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(handed.try_get::<String, _>("status")?, "Queued");
    assert_eq!(handed.try_get::<i32, _>("handedBackCount")?, 1);
    assert_eq!(handed.try_get::<i32, _>("attemptCount")?, 1);
    assert_eq!(
        handed.try_get::<String, _>("errorMessage")?,
        "Attempt 1 was handed back to the queue because the server running it shut down."
    );

    // 5. Three times at most: then it stays, for the round that settles silent runs.
    for (handed_back, is_handed_back) in [(2, true), (3, false)] {
        sqlx::query(
            r#"UPDATE "AIRun" SET "status" = 'Running', "attemptCount" = 4, "handedBackCount" = $2
                WHERE "_id" = $1"#,
        )
        .bind(handback_run_id)
        .bind(handed_back)
        .execute(&pool)
        .await?;
        assert_eq!(
            hand_back_ai_run(&pool, handback_run_id, 4, "Investigation").await?,
            is_handed_back
        );
        let (status, count): (String, i32) =
            sqlx::query_as(r#"SELECT "status", "handedBackCount" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(handback_run_id)
                .fetch_one(&pool)
                .await?;
        assert_eq!(status, if is_handed_back { "Queued" } else { "Running" });
        assert_eq!(count, 3);
    }
    Ok(())
}

#[tokio::test]
async fn telemetry_consumer_persists_to_ch_manages_valkey_and_backpressure() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let prefix = ou_testkit::unique_name("w3a_consumer_test");

    // 1. Telemetry consumer: gzipped staged bodyKey in real Valkey -> live ClickHouse `LogItemV3` + bodyKey reclaimed!
    let (deps, _cache) = make_deps(&pool, env.clone());
    let deps = deps
        .with_clickhouse(ch_client.clone())
        .with_valkey(Arc::clone(&valkey));
    let runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&runtime, &deps);

    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'ConsumerTest', $2)"#,
    )
    .bind(&project_id)
    .bind(format!("consumer-test-{project_id}"))
    .execute(&pool)
    .await?;
    let log_body_key = format!("{prefix}:telemetry:logs");
    let otlp_logs = json!({
        "resourceLogs": [{
            "scopeLogs": [{
                "logRecords": [{
                    "severityText": "ERROR",
                    "severityNumber": 17,
                    "body": { "stringValue": "payment gateway timeout" }
                }]
            }]
        }]
    });
    let gz_logs = gzip_bytes(serde_json::to_string(&otlp_logs)?.as_bytes())?;
    let _: () = valkey
        .client()
        .set(&log_body_key, gz_logs, None, None, false)
        .await?;

    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "type": "Logs",
                "projectId": project_id,
                "bodyKey": log_body_key,
                "contentEncoding": "gzip"
            }),
        ))
        .await?;
    let tel_outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected Telemetry job")?;
    assert!(
        matches!(
            tel_outcome,
            JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            }
        ),
        "expected Telemetry success, got {tel_outcome:?}"
    );

    let ch_logs = ch_client
        .execute(&format!(
            "SELECT severityText, body FROM LogItemV3 WHERE projectId = '{project_id}' FORMAT JSONEachRow"
        ))
        .await?;
    let log_row: Value = serde_json::from_str(
        ch_logs
            .lines()
            .find(|l| !l.trim().is_empty())
            .ok_or("expected inserted LogItemV3 row")?,
    )?;
    assert_eq!(
        log_row.get("severityText").and_then(Value::as_str),
        Some("Error")
    );
    assert_eq!(
        log_row.get("body").and_then(Value::as_str),
        Some("payment gateway timeout")
    );
    let remaining_log_key: Option<Vec<u8>> = valkey.client().get(&log_body_key).await?;
    assert!(
        remaining_log_key.is_none(),
        "Telemetry consumer must delete bodyKey after ClickHouse success"
    );

    // 2. Telemetry consumer ClickHouse failure: preserves bodyKey in Valkey AND sets backpressure key!
    // Uses LocalCacheBackend for `deps.cache` so shared Valkey global backpressure key is untouched.
    let bad_ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let (bp_deps, bp_cache) = make_deps(&pool, env.clone());
    let bp_deps = bp_deps
        .with_clickhouse(bad_ch)
        .with_valkey(Arc::clone(&valkey));
    let bp_runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&bp_runtime, &bp_deps);

    let keep_key = format!("{prefix}:telemetry:keep_on_failure");
    let request = serde_json::to_vec(&json!({ "resourceLogs": [{ "scopeLogs": [{ "logRecords": [{
        "body": { "stringValue": "must survive retry" }, "severityText": "WARN", "severityNumber": 13
    }] }] }] }))?;
    let _: () = valkey
        .client()
        .set(&keep_key, request, None, None, false)
        .await?;

    let mut fail_job = EnqueueJob::new(
        QueueName::Telemetry.as_str(),
        json!({
            "type": "Logs",
            "projectId": project_id,
            "bodyKey": keep_key
        }),
    );
    fail_job.max_attempts = 5;
    bp_runtime.queue_backend().enqueue(&fail_job).await?;
    let bp_outcome = bp_runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected failing Telemetry job")?;
    assert!(
        matches!(
            bp_outcome,
            JobProcessOutcome::OneOff {
                succeeded: false,
                nack: Some(NackOutcome::ScheduledRetry { .. }),
                ..
            }
        ),
        "expected retryable failure on CH refusal, got {bp_outcome:?}"
    );

    let preserved: Option<Vec<u8>> = valkey.client().get(&keep_key).await?;
    assert!(
        preserved.is_some(),
        "bodyKey MUST be preserved in Valkey on retryable ClickHouse failure"
    );
    let bp_flag = bp_cache.get(TELEMETRY_INSERT_BACKPRESSURE_KEY).await?;
    assert!(
        bp_flag.is_some(),
        "TELEMETRY_INSERT_BACKPRESSURE_KEY must be set on ClickHouse storage refusal"
    );
    // Clean up test key in Valkey!
    let _: i64 = valkey.client().del(&keep_key).await?;

    Ok(())
}

/// Verifies `TelemetryConsumer` decodes OTLP protobuf & OTLP JSON for logs, traces,
/// and metrics through the full `ou-telemetry` pipeline (original timestamps, durations,
/// parentSpanId, statusCode, attributes, numeric metric values, project retention,
/// active scrub rules, and clean DLQ failure without deleting corrupt staged bodies) (#16142).
#[tokio::test]
async fn telemetry_consumer_decodes_protobuf_and_json_with_timestamps_pipelines_and_retention(
) -> TestResult {
    ou_testkit::trace_everything();
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch_client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);
    let env = EnvSource::from_pairs([("WORKER_QUEUES", "all")]);
    let prefix = ou_testkit::unique_name("da08_telemetry");

    let project_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "defaultTelemetryRetentionInDays")
           VALUES ($1::uuid, 1, 'PipelineTest', $2, 45)"#,
    )
    .bind(&project_id)
    .bind(format!("pipeline-test-{project_id}"))
    .execute(&pool)
    .await?;

    // Active PG LogScrubRule (email -> redact) to prove TelemetryConsumer runs full pipelines.
    sqlx::query(
        r#"INSERT INTO "LogScrubRule"
           ("_id", "version", "projectId", "name", "patternType", "scrubAction", "fieldsToScrub", "isEnabled", "sortOrder")
           VALUES ($1::uuid, 1, $2::uuid, 'Redact Emails', 'email', 'redact', 'both', true, 0)"#,
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&project_id)
    .execute(&pool)
    .await?;

    let (deps, _cache) = make_deps(&pool, env.clone());
    let deps = deps
        .with_clickhouse(ch_client.clone())
        .with_valkey(Arc::clone(&valkey));
    let runtime = make_runtime(None, &env).await?;
    register_queue_consumers(&runtime, &deps);

    let min_expected_retention = (Utc::now() + ChronoDuration::days(43)).naive_utc();

    // 1. OTLP Protobuf Logs (gzipped)
    let log_ts: u64 = 1_735_689_600_123_456_789;
    let pb_logs = encode_logs_protobuf(&OtlpLogsRequest {
        resource_logs: vec![ResourceLogs {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("billing-api".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_logs: vec![ScopeLogs {
                scope: None,
                log_records: vec![OtlpLogRecord {
                    time_unix_nano: log_ts,
                    observed_time_unix_nano: 0,
                    severity_number: 17,
                    severity_text: "ERROR".into(),
                    body: Some(AnyValue::String(
                        "Invoice failed for alice@example.com".into(),
                    )),
                    attributes: vec![KeyValue {
                        key: "http.method".into(),
                        value: AnyValue::String("POST".into()),
                    }],
                    dropped_attributes_count: 0,
                    flags: 0,
                    trace_id: "aa".repeat(16),
                    span_id: "bb".repeat(8),
                    event_name: String::new(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    });
    let pb_log_key = format!("{prefix}:pb:logs");
    let _: () = valkey
        .client()
        .set(&pb_log_key, gzip_bytes(&pb_logs)?, None, None, false)
        .await?;
    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "type": "Logs",
                "projectId": project_id,
                "bodyKey": pb_log_key,
                "contentType": "application/x-protobuf",
                "contentEncoding": "gzip"
            }),
        ))
        .await?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected protobuf log job")?;
    assert!(
        matches!(
            outcome,
            JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            }
        ),
        "expected protobuf log success, got {outcome:?}"
    );
    let log_remaining: Option<Vec<u8>> = valkey.client().get(&pb_log_key).await?;
    assert!(log_remaining.is_none());

    let log_json = ch_client
        .execute(&format!(
            "SELECT timeUnixNano, body, attributes, primaryEntityId, retentionDate FROM LogItemV3 WHERE projectId = '{project_id}' FORMAT JSONEachRow"
        ))
        .await?;
    let log_row: Value = serde_json::from_str(
        log_json
            .lines()
            .find(|l| !l.trim().is_empty())
            .ok_or("expected LogItemV3 row")?,
    )?;
    assert_eq!(
        json_u64(&log_row["timeUnixNano"]),
        Some(1_735_689_600_123_456_789)
    );
    assert_eq!(
        log_row["body"].as_str(),
        Some("Invoice failed for [REDACTED]")
    );
    assert_eq!(log_row["attributes"]["http.method"].as_str(), Some("POST"));
    assert!(
        !log_row["primaryEntityId"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "service resolution must populate primaryEntityId"
    );
    let log_ret = NaiveDateTime::parse_from_str(
        log_row["retentionDate"]
            .as_str()
            .ok_or("missing retentionDate")?,
        "%Y-%m-%d %H:%M:%S",
    )?;
    assert!(
        log_ret >= min_expected_retention,
        "expected 45-day project retention, got {log_ret}"
    );

    // 2. OTLP Protobuf Traces (raw protobuf)
    let span_start: u64 = 1_735_689_610_000_000_000;
    let span_end: u64 = 1_735_689_610_250_000_000;
    let pb_traces = encode_traces_protobuf(&OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("billing-api".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans: vec![OtlpSpan {
                    trace_id: "11".repeat(16),
                    span_id: "22".repeat(8),
                    trace_state: String::new(),
                    parent_span_id: "1122334455667788".into(),
                    flags: 0,
                    name: "POST /charge".into(),
                    kind: 2,
                    start_time_unix_nano: span_start,
                    end_time_unix_nano: span_end,
                    attributes: vec![KeyValue {
                        key: "db.system".into(),
                        value: AnyValue::String("postgresql".into()),
                    }],
                    dropped_attributes_count: 0,
                    events: vec![],
                    links: vec![],
                    status_code: 2,
                    status_message: "timeout".into(),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    });
    let pb_trace_key = format!("{prefix}:pb:traces");
    let _: () = valkey
        .client()
        .set(&pb_trace_key, pb_traces, None, None, false)
        .await?;
    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "type": "Traces",
                "projectId": project_id,
                "bodyKey": pb_trace_key,
                "contentType": "application/x-protobuf"
            }),
        ))
        .await?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected protobuf trace job")?;
    assert!(matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    // 3. OTLP JSON Traces (preserving original timestamps, duration, parentSpanId, statusCode, attributes)
    let json_trace_key = format!("{prefix}:json:traces");
    let json_traces = serde_json::to_vec(&json!({
        "resourceSpans": [{
            "resource": {
                "attributes": [{ "key": "service.name", "value": { "stringValue": "checkout-api" } }]
            },
            "scopeSpans": [{
                "spans": [{
                    "traceId": "33333333333333333333333333333333",
                    "spanId": "4444444444444444",
                    "parentSpanId": "5555555555555555",
                    "name": "GET /cart",
                    "startTimeUnixNano": "1735689620000000000",
                    "endTimeUnixNano": "1735689620125000000",
                    "status": { "code": 1, "message": "ok" },
                    "attributes": [
                        { "key": "http.route", "value": { "stringValue": "/cart" } }
                    ]
                }]
            }]
        }]
    }))?;
    let _: () = valkey
        .client()
        .set(&json_trace_key, json_traces, None, None, false)
        .await?;
    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "type": "traces",
                "projectId": project_id,
                "bodyKey": json_trace_key,
                "contentType": "application/json"
            }),
        ))
        .await?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected json trace job")?;
    assert!(matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let spans_raw = ch_client
        .execute(&format!(
            "SELECT name, startTimeUnixNano, endTimeUnixNano, durationUnixNano, parentSpanId, statusCode, attributes, retentionDate FROM SpanItemV3 WHERE projectId = '{project_id}' ORDER BY startTimeUnixNano FORMAT JSONEachRow"
        ))
        .await?;
    let span_rows: Vec<Value> = spans_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()?;
    assert_eq!(span_rows.len(), 2);
    assert_eq!(span_rows[0]["name"].as_str(), Some("POST /charge"));
    assert_eq!(
        json_u64(&span_rows[0]["startTimeUnixNano"]),
        Some(1_735_689_610_000_000_000)
    );
    assert_eq!(
        json_u64(&span_rows[0]["endTimeUnixNano"]),
        Some(1_735_689_610_250_000_000)
    );
    assert_eq!(
        json_u64(&span_rows[0]["durationUnixNano"]),
        Some(250_000_000)
    );
    assert_eq!(
        span_rows[0]["parentSpanId"].as_str(),
        Some("1122334455667788")
    );
    assert_eq!(span_rows[0]["statusCode"].as_i64(), Some(2));
    assert_eq!(
        span_rows[0]["attributes"]["db.system"].as_str(),
        Some("postgresql")
    );

    assert_eq!(span_rows[1]["name"].as_str(), Some("GET /cart"));
    assert_eq!(
        json_u64(&span_rows[1]["durationUnixNano"]),
        Some(125_000_000)
    );
    assert_eq!(
        span_rows[1]["parentSpanId"].as_str(),
        Some("5555555555555555")
    );
    assert_eq!(span_rows[1]["statusCode"].as_i64(), Some(1));
    assert_eq!(
        span_rows[1]["attributes"]["http.route"].as_str(),
        Some("/cart")
    );
    let span_ret = NaiveDateTime::parse_from_str(
        span_rows[0]["retentionDate"]
            .as_str()
            .ok_or("missing span retentionDate")?,
        "%Y-%m-%d %H:%M:%S",
    )?;
    assert!(span_ret >= min_expected_retention);

    // 4. OTLP Protobuf Metrics (gzipped, preserving numeric value & timestamp)
    let metric_ts: u64 = 1_735_689_630_000_000_000;
    let pb_metrics = encode_metrics_protobuf(&OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: AnyValue::String("billing-api".into()),
                }],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: vec![OtlpMetric {
                    name: "http.server.duration".into(),
                    description: String::new(),
                    unit: "ms".into(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: vec![KeyValue {
                            key: "route".into(),
                            value: AnyValue::String("/checkout".into()),
                        }],
                        start_time_unix_nano: 0,
                        time_unix_nano: metric_ts,
                        value: Some(NumberValue::Double(42.5)),
                        exemplars: vec![],
                        flags: 0,
                    }]),
                }],
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    });
    let pb_metric_key = format!("{prefix}:pb:metrics");
    let _: () = valkey
        .client()
        .set(&pb_metric_key, gzip_bytes(&pb_metrics)?, None, None, false)
        .await?;
    runtime
        .queue_backend()
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "type": "Metrics",
                "projectId": project_id,
                "bodyKey": pb_metric_key,
                "contentType": "application/x-protobuf",
                "contentEncoding": "gzip"
            }),
        ))
        .await?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected protobuf metrics job")?;
    assert!(matches!(
        outcome,
        JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        }
    ));

    let metric_raw = ch_client
        .execute(&format!(
            "SELECT name, timeUnixNano, value, attributes, retentionDate FROM MetricItemV3 WHERE projectId = '{project_id}' FORMAT JSONEachRow"
        ))
        .await?;
    let metric_row: Value = serde_json::from_str(
        metric_raw
            .lines()
            .find(|l| !l.trim().is_empty())
            .ok_or("expected MetricItemV3 row")?,
    )?;
    assert_eq!(metric_row["name"].as_str(), Some("http.server.duration"));
    assert_eq!(
        json_u64(&metric_row["timeUnixNano"]),
        Some(1_735_689_630_000_000_000)
    );
    assert_eq!(metric_row["value"].as_f64(), Some(42.5));
    assert_eq!(
        metric_row["attributes"]["route"].as_str(),
        Some("/checkout")
    );
    let metric_ret = NaiveDateTime::parse_from_str(
        metric_row["retentionDate"]
            .as_str()
            .ok_or("missing metric retentionDate")?,
        "%Y-%m-%d %H:%M:%S",
    )?;
    assert!(metric_ret >= min_expected_retention);

    // 5. Corrupt staged protobuf fails cleanly into DLQ and does NOT silently delete bodyKey.
    let corrupt_pb_key = format!("{prefix}:pb:corrupt");
    let _: () = valkey
        .client()
        .set(
            &corrupt_pb_key,
            vec![
                0xff_u8, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
            ],
            None,
            None,
            false,
        )
        .await?;
    let mut bad_pb_job = EnqueueJob::new(
        QueueName::Telemetry.as_str(),
        json!({
            "type": "Logs",
            "projectId": project_id,
            "bodyKey": corrupt_pb_key,
            "contentType": "application/x-protobuf"
        }),
    );
    bad_pb_job.max_attempts = 1;
    runtime.queue_backend().enqueue(&bad_pb_job).await?;
    let bad_outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected corrupt protobuf job")?;
    assert!(
        matches!(
            bad_outcome,
            JobProcessOutcome::OneOff {
                succeeded: false,
                nack: Some(NackOutcome::DeadLettered),
                ..
            }
        ),
        "corrupt protobuf must move to DLQ cleanly, got {bad_outcome:?}"
    );
    let kept_corrupt: Option<Vec<u8>> = valkey.client().get(&corrupt_pb_key).await?;
    assert!(
        kept_corrupt.is_some(),
        "corrupt bodyKey must NOT be silently deleted on decode failure"
    );
    let _: i64 = valkey.client().del(&corrupt_pb_key).await?;

    Ok(())
}

fn json_u64(v: &Value) -> Option<u64> {
    v.as_u64()
        .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
}
