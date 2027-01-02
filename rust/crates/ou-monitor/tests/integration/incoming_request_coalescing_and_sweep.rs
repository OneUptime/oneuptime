//! Live PostgreSQL + Valkey + ClickHouse integration tests for Incoming Request
//! coalescing, skipped-request logging, Valkey arrival tracking, restart grace,
//! evaluation skip caching, lock renewal, and horizontal heartbeat sweep fan-out
//! (#14140, #14207, #14216). What waits for its turn does so in PostgreSQL (#17510),
//! with a Valkey and without one (#18722).

use crate::silent_servers::look_for_silent_servers;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use fred::cmd;
use fred::interfaces::{ClientLike, KeysInterface};
use fred::types::{ClusterHash, CustomCommand};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::testing::each_server_cache;
use ou_cache::{
    AtomicCacheBackend, CacheBackend, DistributedLock, LocalCacheBackend, LockLease, ServerCache,
    ValkeyCacheBackend,
};
use ou_config::EnvSource;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    CreateBy, DbError, HookContext, ModelHooks, OnCreate, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::{CoreDomainConfig, CoreDomainState, MonitorStore, PgCoreStore};
use ou_jobs::PgJobQueue;
use ou_monitor::edge::KnownKeys;
use ou_monitor::evaluator::{
    CoreStatusWriter, Evaluation, EvaluationError, MonitorStatusWriter, PgMonitorEvaluator,
    StatusChange, StatusWrite,
};
use ou_monitor::incoming_jobs::{
    CheckHeartbeat, IncomingRequestJob, IncomingRequestPendingJob, MonitorIngestQueueSink,
    MonitorSweepEvaluationJob, PgMonitorIngestQueueSink, SweepOutcome, CHECK_HEARTBEAT,
};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::incoming_request_stores::{
    IncomingRequestLatestPayloadStore, IncomingRequestPendingStore, IncomingRequestReceivedAtStore,
    PendingRequestLimits,
};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{incoming_request_pending_job, jobs, register, IngestJob, QUEUE};
use ou_monitor::lock_renewal::LockLeaseRenewer;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::CheckServerOnlineStatusExecutor;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerConfig, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::error::Error;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

#[cfg(target_os = "linux")]
mod large_requests;

type TestResult = Result<(), Box<dyn Error>>;

const DOWN: &str = "c0ffee00-0000-4000-8000-0000000000aa";
const UP: &str = "c0ffee00-0000-4000-8000-0000000000bb";
const OFFLINE_CRITERIA: &str = "c0ffee00-0000-4000-8000-000000000001";
const ONLINE_CRITERIA: &str = "c0ffee00-0000-4000-8000-000000000002";

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_default()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn connect_valkey() -> Result<Option<Arc<ValkeyCacheBackend>>, Box<dyn Error>> {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(None);
    };
    Ok(Some(Arc::new(ValkeyCacheBackend::connect(&url).await?)))
}

/// What a server keeps of incoming requests, by the cache it has.
struct Kept {
    pending: IncomingRequestPendingStore,
    received_at: IncomingRequestReceivedAtStore,
    latest_payload: IncomingRequestLatestPayloadStore,
}

impl Kept {
    fn on(server: &Arc<dyn ServerCache>, pool: &PgPool) -> Self {
        let limits = PendingRequestLimits::default();
        let pending = IncomingRequestPendingStore::postgres(pool.clone(), limits);
        match server.as_valkey().map(ValkeyCacheBackend::client) {
            Some(valkey) => Self {
                pending,
                received_at: IncomingRequestReceivedAtStore::valkey(valkey.clone()),
                latest_payload: IncomingRequestLatestPayloadStore::valkey(valkey.clone()),
            },
            None => Self {
                pending,
                received_at: IncomingRequestReceivedAtStore::in_memory(),
                latest_payload: IncomingRequestLatestPayloadStore::in_memory(),
            },
        }
    }
}

/// The keys of a monitor's list in Valkey in a release up to 18.7, by the hash of its key: that of
/// the requests' ids, and that of the requests.
fn list_in_valkey(hash: &str) -> [String; 2] {
    ["pending", "pending-requests"].map(|kind| format!("incoming-request:{kind}:{hash}"))
}

/// Leaves requests waiting in `valkey` as such a release does: with the `status` each brings, and
/// how often it failed.
async fn left_in_valkey(
    valkey: &ValkeyCacheBackend,
    key: &str,
    requests: &[(&str, &str, usize)],
) -> TestResult {
    let hash = IncomingRequestPendingStore::get_secret_key_hash(key);
    let [list, requests_of_list] = list_in_valkey(&hash);
    let client = valkey.client();
    for (id, status, failures) in requests {
        let request = request_saying(key, status).to_string();
        let bytes = request.len().to_string();
        let failures = [format!("failures:{id}"), failures.to_string()];
        let fields = [requests_of_list.clone(), id.to_string(), request];
        let _: i64 = client
            .custom(cmd!("RPUSH"), vec![list.clone(), id.to_string()])
            .await?;
        let _: i64 = client
            .custom(cmd!("HSET"), [&fields[..], &failures[..]].concat())
            .await?;
        let _: i64 = client
            .custom(
                cmd!("HINCRBY"),
                vec![requests_of_list.clone(), "bytes".to_string(), bytes],
            )
            .await?;
    }
    Ok(())
}

/// Under this a test has its database of Valkey to itself.
const TAKEN: &str = "a-test-of-the-monitors-has-this-database";

/// A database of the test's Valkey that no other run of these tests has now.
async fn valkey_of_its_own() -> Result<Option<ValkeyCacheBackend>, Box<dyn Error>> {
    let Some(url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(None);
    };
    let mut url = Url::parse(&url)?;
    for number in [1, 2, 3, 12, 14, 15] {
        url.set_path(&number.to_string());
        let valkey = ValkeyCacheBackend::connect(url.as_str()).await?;
        let is_free = valkey.set_if_absent(TAKEN, "1".to_string(), Duration::from_secs(120));
        if is_free.await? {
            return Ok(Some(valkey));
        }
    }
    Err("other tests have every database".into())
}

/// How many jobs wait to work through a monitor's requests.
async fn queued_pending_jobs(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = 'MonitorIngest' AND "payload"->>'jobName' = $1 AND "status" = 'queued'"#,
    )
    .bind(jobs::INCOMING_REQUEST_PENDING)
    .fetch_one(pool)
    .await
}

async fn seed_project_with_statuses(pool: &PgPool) -> Result<(Uuid, Uuid, Uuid), sqlx::Error> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'IR Test', $2)"#,
    )
    .bind(project)
    .bind(format!("ir-test-{project}"))
    .execute(pool)
    .await?;

    for (status_id, name, operational, priority) in
        [(DOWN, "Offline", false, 2), (UP, "Operational", true, 1)]
    {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, $3, $3, '#00ff00', $4, $5)"#,
        )
        .bind(id(status_id))
        .bind(project)
        .bind(name)
        .bind(priority)
        .bind(operational)
        .execute(pool)
        .await?;
    }

    let severity = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1)"#,
    )
    .bind(severity)
    .bind(project)
    .execute(pool)
    .await?;

    let incident_open = Uuid::new_v4();
    let incident_resolved = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "isResolvedState")
           VALUES ($1, 1, $3, 'Investigating', 'investigating', '#ff0000', 1, true, false),
                  ($2, 1, $3, 'Resolved', 'resolved', '#00ff00', 2, false, true)"#,
    )
    .bind(incident_open)
    .bind(incident_resolved)
    .bind(project)
    .execute(pool)
    .await?;

    Ok((project, severity, incident_resolved))
}

async fn seed_monitor_with_key(
    pool: &PgPool,
    project: Uuid,
    steps: &Value,
    status: &str,
    encryption_secret: &str,
) -> Result<(Uuid, String), sqlx::Error> {
    let monitor = Uuid::new_v4();
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps",
               "incomingRequestSecretKey", "incomingRequestSecretKeyHash"
           )
           VALUES ($1, 1, $2, $3, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(format!("monitor-{monitor}"))
    .bind(INCOMING_REQUEST)
    .bind(id(status))
    .bind(steps)
    .bind(encrypt(&key, encryption_secret))
    .bind(legacy_hash_bare(&key, encryption_secret))
    .execute(pool)
    .await?;
    Ok((monitor, key))
}

fn heartbeat_steps(minutes: i64) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": OFFLINE_CRITERIA,
                                        "name": "Offline",
                                        "filterCondition": "All",
                                        "filters": [{
                                            "checkOn": "Incoming Request",
                                            "filterType": "Not Recieved In Minutes",
                                            "value": minutes
                                        }],
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": DOWN
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": ONLINE_CRITERIA,
                                        "name": "Online",
                                        "filterCondition": "All",
                                        "filters": [{
                                            "checkOn": "Incoming Request",
                                            "filterType": "Recieved In Minutes",
                                            "value": minutes
                                        }],
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": UP
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    })
}

fn server_steps() -> Value {
    let criteria = |criteria_id: &str, is_online: &str, status: &str| {
        json!({
            "_type": "MonitorCriteriaInstance",
            "value": {
                "id": criteria_id,
                "name": status,
                "filterCondition": "All",
                "filters": [{ "checkOn": "Is Online", "filterType": is_online }],
                "changeMonitorStatus": true,
                "monitorStatusId": status
            }
        })
    };
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                criteria(OFFLINE_CRITERIA, "False", DOWN),
                                criteria(ONLINE_CRITERIA, "True", UP),
                            ]
                        }
                    }
                }
            }]
        }
    })
}

fn ungrouped_body_steps() -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": OFFLINE_CRITERIA,
                                        "name": "Body Says Down",
                                        "filterCondition": "All",
                                        "filters": [{
                                            "checkOn": "Request Body",
                                            "filterType": "Contains",
                                            "value": "\"status\":\"down\""
                                        }],
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": DOWN
                                    }
                                },
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": ONLINE_CRITERIA,
                                        "name": "Body Says Up",
                                        "filterCondition": "All",
                                        "filters": [{
                                            "checkOn": "Request Body",
                                            "filterType": "Contains",
                                            "value": "\"status\":\"up\""
                                        }],
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": UP
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    })
}

fn grouped_alert_steps(severity_id: Uuid) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": {
                            "monitorCriteriaInstanceArray": [
                                {
                                    "_type": "MonitorCriteriaInstance",
                                    "value": {
                                        "id": OFFLINE_CRITERIA,
                                        "name": "Service Alert",
                                        "filterCondition": "All",
                                        "filters": [{
                                            "checkOn": "Request Body",
                                            "filterType": "Contains",
                                            "value": "service"
                                        }],
                                        "changeMonitorStatus": true,
                                        "monitorStatusId": DOWN,
                                        "createIncidents": true,
                                        "incidents": [{
                                            "id": "inc-tpl-1",
                                            "title": "Service {{service}} down",
                                            "description": "Alert for {{service}}",
                                            "incidentSeverityId": severity_id.to_string(),
                                            "autoResolveIncident": true
                                        }],
                                        "incidentGrouping": {
                                            "groupByJSONPath": "requestBody.service",
                                            "resolvedWhenJSONPath": "requestBody.status",
                                            "resolvedWhenValue": "resolved"
                                        }
                                    }
                                }
                            ]
                        }
                    }
                }
            }]
        }
    })
}

fn build_domain(pool: &PgPool) -> (Arc<PgCoreStore>, Arc<CoreDomainState>) {
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "ir-coalesce-",
        "sweep-test"
    )));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    ));
    (store, state)
}

struct IncidentStateHooks {
    pool: PgPool,
}

#[async_trait]
impl ModelHooks for IncidentStateHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if ctx.table.table_name == "Incident" {
            let project_id = create_by
                .data
                .get("projectId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let created: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 AND "isCreatedState" = true LIMIT 1"#,
            )
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            create_by
                .data
                .insert("currentIncidentStateId".to_string(), json!(created));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if ctx.table.table_name == "IncidentStateTimeline" {
            let state_id = created
                .get("incidentStateId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            let inc_id = created
                .get("incidentId")
                .and_then(Value::as_str)
                .and_then(|s| Uuid::parse_str(s).ok());
            sqlx::query(r#"UPDATE "Incident" SET "currentIncidentStateId" = $1 WHERE "_id" = $2"#)
                .bind(state_id)
                .bind(inc_id)
                .execute(&self.pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
        }
        Ok(created)
    }
}

fn build_evaluator(
    pool: &PgPool,
    status: Arc<dyn MonitorStatusWriter>,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Result<PgMonitorEvaluator, Box<dyn Error>> {
    let mut hooks = PgHookRegistry::new();
    let hook_impl: Arc<dyn ModelHooks> = Arc::new(IncidentStateHooks { pool: pool.clone() });
    hooks.register("Incident", Arc::clone(&hook_impl))?;
    hooks.register("IncidentStateTimeline", hook_impl)?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let records = MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new());
    let mut eval = PgMonitorEvaluator::new(
        pool.clone(),
        status,
        records,
        Arc::new(LocalCacheBackend::new(1024)),
    );
    if let Some(cache) = cache {
        eval = eval.with_cache(cache);
    }
    Ok(eval)
}

async fn build_worker_runtime(
    pool: &PgPool,
    jobs_to_register: &[Arc<dyn IngestJob>],
) -> Result<WorkerRuntime, Box<dyn Error>> {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.8.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queue = PgQueueBackend::new(pool.clone());
    queue.ensure_schema().await?;
    let runtime = WorkerRuntime::new(
        config,
        Arc::new(queue),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime.open_boot_gate();
    register(&runtime, jobs_to_register);
    Ok(runtime)
}

async fn status_of(store: &PgCoreStore, monitor: Uuid) -> Result<String, Box<dyn Error>> {
    Ok(store
        .get_monitor(&monitor.to_string())
        .await?
        .ok_or("monitor row")?
        .current_monitor_status_id)
}

fn sweep_context(deadline: JobDeadline) -> WorkerJobContext {
    WorkerJobContext::new(
        CHECK_HEARTBEAT,
        QueueName::WorkerCritical,
        json!({}),
        deadline,
    )
}

#[derive(Debug)]
struct FailingStatusWriter {
    should_fail: Arc<AtomicBool>,
    inner: CoreStatusWriter,
}

#[async_trait]
impl MonitorStatusWriter for FailingStatusWriter {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.inner.current_status(monitor_id).await
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.inner.last_status(monitor_id).await
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        if self.should_fail.load(Ordering::SeqCst) {
            return Err(EvaluationError::Locked("injected status failure".into()));
        }
        self.inner.change_status(change).await
    }
}

#[derive(Debug)]
struct CountingRenewer {
    calls: Arc<AtomicUsize>,
}

#[async_trait]
impl LockLeaseRenewer for CountingRenewer {
    async fn renew(&self, _lease: &LockLease, _ttl: Duration) -> Result<bool, String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

#[tokio::test]
async fn grouped_monitor_evaluates_fifo_logs_skipped_requests_and_caps_per_job() -> TestResult {
    ou_testkit::trace_everything();
    for server in each_server_cache().await? {
        grouped_monitor_on(server).await?;
    }
    Ok(())
}

async fn grouped_monitor_on(server: Arc<dyn ServerCache>) -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
        return Ok(());
    };
    let kept = Kept::on(&server, &pool);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, severity, resolved_state) = seed_project_with_statuses(&pool).await?;
    let (monitor_id, key) =
        seed_monitor_with_key(&pool, project, &grouped_alert_steps(severity), UP, &secret).await?;

    let (_, domain_state) = build_domain(&pool);
    let evaluator = build_evaluator(
        &pool,
        Arc::new(CoreStatusWriter::new(domain_state)),
        Some(Arc::clone(&server) as Arc<dyn CacheBackend>),
    )?
    .with_clickhouse(ch_client.clone());

    let pending_store = kept.pending;
    let sink: Arc<dyn MonitorIngestQueueSink> =
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone()));

    let single_job = IncomingRequestJob::new(
        evaluator,
        MonitorKeys::new(pool.clone(), key_secrets),
        SecretGate::new(pool.clone(), KeySecrets::new(secret, None), None),
    )
    .with_known_keys(KnownKeys::new(Arc::clone(&server) as Arc<dyn CacheBackend>))
    .with_received_at_store(kept.received_at);
    // Cap at 1 request per job so we also verify re-enqueueing remaining work!
    let pending_job = Arc::new(
        IncomingRequestPendingJob::new(
            pool.clone(),
            single_job,
            pending_store.clone(),
            Arc::clone(&sink),
        )
        .with_max_requests_per_job(1),
    );

    let now = Utc::now();
    let limits = PendingRequestLimits {
        max_requests: 2,
        max_bytes: 16 * 1024 * 1024,
    };

    // Push 4 requests with max_requests=2:
    //   req-1 (gamma firing)   -> head (always preserved so an active worker's peek stays intact)
    //   req-2 (alpha firing)   -> evicted over request limit
    //   req-3 (beta firing)    -> evicted over request limit
    //   req-4 (gamma resolved) -> kept (tail)
    for (idx, (service, status)) in [
        ("gamma", "firing"),
        ("alpha", "firing"),
        ("beta", "firing"),
        ("gamma", "resolved"),
    ]
    .into_iter()
    .enumerate()
    {
        let payload = json!({
            "secretKey": key,
            "requestHeaders": { "content-type": "application/json" },
            "requestBody": { "service": service, "status": status },
            "requestMethod": "POST",
            "ingestionTimestamp": iso(now + ChronoDuration::seconds(idx as i64)),
            "presentedSecretHashes": [],
        });
        pending_store
            .push(&key, &format!("req-{}", idx + 1), &payload, Some(limits))
            .await?;
    }

    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);

    // Run 1: evaluates req-3 ("gamma" firing), records skipped note for 2 evicted
    // requests, and re-enqueues a deduplicated pending job for req-4!
    let eval1: Option<Evaluation> = pending_job
        .apply_with_context(&json!({ "secretKeyHash": hash }), false)
        .await?;
    assert!(eval1.is_some());

    assert_eq!(
        queued_pending_jobs(&pool).await?,
        1,
        "max_requests_per_job=1 must re-enqueue the monitor's pending job for remaining requests"
    );

    // Verify gamma's incident is open (not resolved yet) and alpha/beta never opened.
    let open_incidents: Vec<(String, Uuid)> = sqlx::query_as(
        r#"SELECT "title", "currentIncidentStateId" FROM "Incident" WHERE "projectId" = $1 ORDER BY "createdAt" ASC"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        open_incidents.len(),
        1,
        "only gamma should have an incident"
    );
    assert!(
        open_incidents[0].0.contains("gamma"),
        "expected gamma incident, got {}",
        open_incidents[0].0
    );
    assert_ne!(open_incidents[0].1, resolved_state);

    // Run 2 via WorkerRuntime claiming the re-enqueued pending job: evaluates
    // req-4 ("gamma" resolved) in FIFO order and auto-resolves gamma's incident!
    let runtime = build_worker_runtime(&pool, &[pending_job as Arc<dyn IngestJob>]).await?;
    let processed = runtime.process_next_job(QUEUE).await?;
    assert!(matches!(
        processed,
        Some(JobProcessOutcome::OneOff {
            ref job_name,
            succeeded: true,
            ..
        }) if job_name == jobs::INCOMING_REQUEST_PENDING
    ));

    let final_incidents: Vec<(String, Uuid)> = sqlx::query_as(
        r#"SELECT "title", "currentIncidentStateId" FROM "Incident" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(final_incidents.len(), 1);
    assert_eq!(
        final_incidents[0].1, resolved_state,
        "FIFO order ensures req-4 resolves the incident opened by req-3"
    );
    assert!(!pending_store.has_pending(&hash).await?);

    // Verify ClickHouse MonitorLogV4 recorded the skipped-requests note on req-3
    // (and ONLY once — cleared before req-4!).
    let rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor_id}' ORDER BY time ASC"
        ))
        .await?;
    assert_eq!(
        rows.len(),
        2,
        "expected 2 MonitorLogV4 entries (req-3 and req-4)"
    );
    let log_req3: Value = serde_json::from_str(rows[0]["logBody"].as_str().ok_or("logBody 0")?)?;
    let log_req4: Value = serde_json::from_str(rows[1]["logBody"].as_str().ok_or("logBody 1")?)?;

    let skipped_events_3: Vec<&Value> = log_req3["evaluationSummary"]["events"]
        .as_array()
        .ok_or("events 3")?
        .iter()
        .filter(|e| e["type"] == "requests-skipped")
        .collect();
    assert_eq!(
        skipped_events_3.len(),
        1,
        "req-1 must report requests-skipped"
    );
    let title = skipped_events_3[0]["title"].as_str().unwrap_or_default();
    let msg = skipped_events_3[0]["message"].as_str().unwrap_or_default();
    assert_eq!(title, "Requests not evaluated: 2");
    assert!(
        msg.contains("More requests were waiting to be evaluated than the 2 this monitor keeps"),
        "unexpected skipped message: {msg}"
    );

    let skipped_events_4: Vec<&Value> = log_req4["evaluationSummary"]["events"]
        .as_array()
        .ok_or("events 4")?
        .iter()
        .filter(|e| e["type"] == "requests-skipped")
        .collect();
    assert!(
        skipped_events_4.is_empty(),
        "skipped counter must be cleared after req-3 reports it"
    );
    Ok(())
}

#[tokio::test]
async fn ungrouped_evaluates_newest_only_and_supports_legacy_coalesced_and_failure_eviction(
) -> TestResult {
    ou_testkit::trace_everything();
    for server in each_server_cache().await? {
        ungrouped_monitor_on(server).await?;
    }
    Ok(())
}

async fn ungrouped_monitor_on(server: Arc<dyn ServerCache>) -> TestResult {
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some((_ch_db, ch_client)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
        return Ok(());
    };
    let kept = Kept::on(&server, &pool);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (monitor_id, key) =
        seed_monitor_with_key(&pool, project, &ungrouped_body_steps(), UP, &secret).await?;

    let (store, domain_state) = build_domain(&pool);
    let fail_flag = Arc::new(AtomicBool::new(false));
    let status_writer = Arc::new(FailingStatusWriter {
        should_fail: Arc::clone(&fail_flag),
        inner: CoreStatusWriter::new(domain_state),
    });
    let evaluator = build_evaluator(
        &pool,
        status_writer,
        Some(Arc::clone(&server) as Arc<dyn CacheBackend>),
    )?
    .with_clickhouse(ch_client.clone());

    let pending_store = kept.pending;
    let latest_payload_store = kept.latest_payload;
    let sink: Arc<dyn MonitorIngestQueueSink> =
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone()));

    let single_job = IncomingRequestJob::new(
        evaluator,
        MonitorKeys::new(pool.clone(), key_secrets),
        SecretGate::new(pool.clone(), KeySecrets::new(secret, None), None),
    )
    .with_latest_payload_store(latest_payload_store.clone());
    let pending_job = Arc::new(IncomingRequestPendingJob::new(
        pool.clone(),
        single_job.clone(),
        pending_store.clone(),
        Arc::clone(&sink),
    ));

    let now = Utc::now();
    // 1. Ungrouped monitor with 3 waiting requests (down, down, up):
    //    must jump straight to req-3 ("up") via remove_through and ignore req-1 & req-2!
    for (idx, status) in ["down", "down", "up"].into_iter().enumerate() {
        let payload = json!({
            "secretKey": key,
            "requestHeaders": {},
            "requestBody": { "status": status },
            "requestMethod": "POST",
            "ingestionTimestamp": iso(now + ChronoDuration::seconds(idx as i64)),
            "presentedSecretHashes": [],
        });
        pending_store
            .push(&key, &format!("u-{}", idx + 1), &payload, None)
            .await?;
    }

    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    pending_job
        .apply_with_context(&json!({ "secretKeyHash": hash }), false)
        .await?;
    assert_eq!(status_of(&store, monitor_id).await?, UP);
    assert!(!pending_store.has_pending(&hash).await?);

    // Only 1 MonitorLogV4 row should have been written (req-3 only, never req-1 or req-2).
    let rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor_id}'"
        ))
        .await?;
    assert_eq!(
        rows.len(),
        1,
        "ungrouped monitor must evaluate only the newest request"
    );

    // 2. Legacy coalescedPayloadId upgrade path reads from IncomingRequestLatestPayloadStore
    //    and deletes the Valkey hash once consumed.
    let legacy_id = Uuid::new_v4().to_string();
    let legacy_payload = json!({
        "secretKey": key,
        "requestHeaders": {},
        "requestBody": { "status": "down" },
        "requestMethod": "POST",
        "ingestionTimestamp": iso(now + ChronoDuration::seconds(10)),
        "presentedSecretHashes": [],
    });
    latest_payload_store
        .store(&key, &legacy_id, &legacy_payload)
        .await?;
    single_job
        .apply(&json!({
            "secretKey": key,
            "coalescedPayloadId": legacy_id,
        }))
        .await?;
    assert_eq!(status_of(&store, monitor_id).await?, DOWN);
    assert!(
        latest_payload_store.get_latest(&key).await?.is_none(),
        "coalescedPayloadId hash must be cleared once evaluated"
    );

    // 3. Final-attempt failure queues a 60s delayed retry job so waiting requests are never stranded.
    //    (Status is currently DOWN; push "up" so write_status runs and triggers injected failure.)
    pending_store
        .push(
            &key,
            "fail-req-1",
            &json!({
                "secretKey": key,
                "requestHeaders": {},
                "requestBody": { "status": "up" },
                "requestMethod": "POST",
                "ingestionTimestamp": iso(now + ChronoDuration::seconds(20)),
                "presentedSecretHashes": [],
            }),
            None,
        )
        .await?;
    fail_flag.store(true, Ordering::SeqCst);
    let err = pending_job
        .apply_with_context(&json!({ "secretKeyHash": hash }), true)
        .await;
    assert!(err.is_err(), "injected status failure must fail the job");
    let delayed_delay_secs: f64 = sqlx::query_scalar(
        r#"SELECT EXTRACT(EPOCH FROM ("available_at" - NOW()))::double precision
           FROM "ou_jobs"
           WHERE "queue" = 'MonitorIngest' AND "payload"->>'jobName' = $1 AND "status" = 'queued'
           ORDER BY "id" DESC LIMIT 1"#,
    )
    .bind(jobs::INCOMING_REQUEST_PENDING)
    .fetch_one(&pool)
    .await?;
    assert!(
        delayed_delay_secs >= 45.0,
        "final-attempt failure must schedule a ~60s delayed retry, got {delayed_delay_secs}s"
    );

    // 4. A request that failed three times is given up, and the monitor's log says so (#17161).
    let given_up = format!(
        "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor_id}'
           AND logBody LIKE '%OneUptime failed to evaluate this check%'"
    );
    for (attempt, is_given_up) in [(2, false), (3, true)] {
        let tried = pending_job
            .apply_with_context(&json!({ "secretKeyHash": hash }), false)
            .await;
        assert_eq!(tried.is_ok(), is_given_up, "attempt {attempt}: {tried:?}");
        assert_eq!(
            pending_store.has_pending(&hash).await?,
            !is_given_up,
            "attempt {attempt}"
        );
        let said: Vec<Value> = ch_client.query_json_rows(&given_up).await?;
        assert_eq!(said.len(), usize::from(is_given_up), "attempt {attempt}");
    }
    Ok(())
}

/// The job that works through a monitor's waiting requests, which finds the monitor in the
/// database of `monitors`.
fn pending_job(
    pool: &PgPool,
    monitors: &PgPool,
    evaluator: &PgMonitorEvaluator,
    key_secrets: &KeySecrets,
    store: IncomingRequestPendingStore,
) -> Arc<dyn IngestJob> {
    Arc::new(IncomingRequestPendingJob::new(
        pool.clone(),
        IncomingRequestJob::new(
            evaluator.clone(),
            MonitorKeys::new(monitors.clone(), key_secrets.clone()),
            SecretGate::new(monitors.clone(), key_secrets.clone(), None),
        ),
        store,
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone())),
    ))
}

/// A request with its sender's `status`, as the endpoint keeps it.
fn request_saying(key: &str, status: &str) -> Value {
    json!({
        "secretKey": key,
        "requestHeaders": {},
        "requestBody": { "status": status },
        "requestMethod": "POST",
        "ingestionTimestamp": iso(Utc::now()),
        "presentedSecretHashes": [],
    })
}

/// A server that is killed between taking a request and queueing its job, or whose last attempt
/// at one failed while PostgreSQL was away, leaves it waiting with no job. The next sweep queues
/// one (#17510).
#[tokio::test]
async fn a_request_left_waiting_without_a_job_is_evaluated_after_the_next_sweep() -> TestResult {
    ou_testkit::trace_everything();
    for server in each_server_cache().await? {
        a_request_left_waiting_on(server).await?;
    }
    Ok(())
}

async fn a_request_left_waiting_on(server: Arc<dyn ServerCache>) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (monitor, key) =
        seed_monitor_with_key(&pool, project, &ungrouped_body_steps(), UP, &secret).await?;
    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let (store, domain_state) = build_domain(&pool);
    let cache = Arc::clone(&server) as Arc<dyn CacheBackend>;
    let evaluator = build_evaluator(
        &pool,
        Arc::new(CoreStatusWriter::new(domain_state)),
        Some(Arc::clone(&cache)),
    )?;
    let waiting = Kept::on(&server, &pool).pending;
    // A lock of its own: the tests share one Valkey, where another one's sweep may hold it.
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::clone(&cache),
        Arc::new(LocalCacheBackend::new(1)),
    )
    .with_known_keys(KnownKeys::new(cache), key_secrets.clone())
    .with_pending_store(waiting.clone())
    .with_sweep_queue(Arc::new(PgMonitorIngestQueueSink::new(pool.clone())));
    let job = pending_job(&pool, &pool, &evaluator, &key_secrets, waiting.clone());
    let runtime = build_worker_runtime(&pool, &[job]).await?;

    for (statuses, judged) in [(["up", "down"], DOWN), (["down", "up"], UP)] {
        for (id, status) in ["r1", "r2"].into_iter().zip(statuses) {
            waiting
                .push(&key, id, &request_saying(&key, status), None)
                .await?;
        }
        assert_eq!(queued_pending_jobs(&pool).await?, 0);

        for _ in 0..2 {
            sweep
                .sweep(&sweep_context(JobDeadline::none()), Utc::now())
                .await?;
            assert_eq!(queued_pending_jobs(&pool).await?, 1);
        }
        assert!(matches!(
            runtime.process_next_job(QUEUE).await?,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ));
        assert_eq!(status_of(&store, monitor).await?, judged);
        assert!(!waiting.has_pending(&hash).await?);
    }

    // Nothing waits any more, so nothing is queued.
    sweep
        .sweep(&sweep_context(JobDeadline::none()), Utc::now())
        .await?;
    assert_eq!(queued_pending_jobs(&pool).await?, 0);
    Ok(())
}

/// A release up to 18.7 kept what waits in Valkey. It came before what waits here, so a job of its
/// monitor has it evaluated first (#18722).
#[tokio::test]
async fn requests_left_in_valkey_are_evaluated_before_those_that_came_since() -> TestResult {
    ou_testkit::trace_everything();
    let valkey = ou_testkit::or_skip!(connect_valkey().await?);
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (monitor, key) =
        seed_monitor_with_key(&pool, project, &ungrouped_body_steps(), UP, &secret).await?;
    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let (store, domain_state) = build_domain(&pool);
    let (evaluator, _) = just_started(&pool, &domain_state)?;
    let waiting =
        IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default())
            .with_those_left_in(ValkeyCacheBackend::clone(&valkey));
    let job = pending_job(&pool, &pool, &evaluator, &key_secrets, waiting.clone());
    let runtime = build_worker_runtime(&pool, &[job]).await?;
    let queue = PgMonitorIngestQueueSink::new(pool.clone());

    for (left, came_since, judged) in [
        (&[("r1", "up", 0), ("r2", "down", 0)][..], None, DOWN),
        (&[("r3", "down", 0)][..], Some("up"), UP),
    ] {
        left_in_valkey(&valkey, &key, left).await?;
        if let Some(status) = came_since {
            waiting
                .push(&key, "r4", &request_saying(&key, status), None)
                .await?;
        }
        queue
            .enqueue(&incoming_request_pending_job(&hash, None, Duration::ZERO))
            .await?;
        assert!(matches!(
            runtime.process_next_job(QUEUE).await?,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ));
        assert_eq!(status_of(&store, monitor).await?, judged);
        assert!(!waiting.has_pending(&hash).await?);
        let there: i64 = valkey
            .client()
            .exists(Vec::from(list_in_valkey(&hash)))
            .await?;
        assert_eq!(there, 0);
    }
    Ok(())
}

/// The lists of all monitors are taken over at once when that release's last worker has stopped:
/// until then it evaluates them.
#[tokio::test]
async fn what_waits_in_valkey_is_taken_over_when_no_older_worker_runs() -> TestResult {
    let valkey = ou_testkit::or_skip!(valkey_of_its_own().await?);
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let waiting = IncomingRequestPendingStore::postgres(pool, PendingRequestLimits::default())
        .with_those_left_in(valkey.clone());
    let keys = [(); 2].map(|()| Uuid::new_v4().to_string());
    for key in &keys {
        left_in_valkey(&valkey, key, &[("r1", "up", 2), ("r2", "down", 0)]).await?;
    }
    let [key, other_key] = &keys;
    waiting
        .push(key, "r3", &request_saying(key, "up"), None)
        .await?;

    // The name of a worker's connection.
    let is_named = async |name: &str| -> TestResult {
        let client = CustomCommand::new_static("CLIENT", ClusterHash::Random, false);
        let named = vec!["SETNAME".to_string(), name.to_string()];
        let _: () = valkey.client().custom(client, named).await?;
        Ok(())
    };
    is_named("bull:TW9uaXRvckluZ2VzdA==:w:18.7.6").await?;
    assert!(!waiting.take_over_all().await?);
    let hash = IncomingRequestPendingStore::get_secret_key_hash(key);
    let newest = waiting
        .peek_newest(&hash, None)
        .await?
        .ok_or("nothing waits")?;
    assert_eq!(newest.waiting, 1);

    is_named("").await?;
    let (one, another) = tokio::join!(waiting.take_over_all(), waiting.take_over_all());
    assert!(one? && another?, "two servers look at once");
    let oldest = waiting
        .peek_oldest(&hash, None)
        .await?
        .ok_or("nothing waits")?;
    assert_eq!(
        (oldest.request_id.as_str(), oldest.failures, oldest.waiting),
        ("r1", 2, 3)
    );
    assert_eq!(oldest.payload["requestBody"]["status"], "up");
    let newest = waiting
        .peek_newest(&hash, None)
        .await?
        .ok_or("nothing waits")?;
    assert_eq!(newest.request_id, "r3");
    let other = IncomingRequestPendingStore::get_secret_key_hash(other_key);
    let newest = waiting
        .peek_newest(&other, None)
        .await?
        .ok_or("nothing waits")?;
    assert_eq!((newest.request_id.as_str(), newest.waiting), ("r2", 2));
    let left = valkey.keys_where(|key| key != TAKEN).await?;
    assert_eq!(left, [""; 0]);
    valkey.delete(TAKEN).await?;
    Ok(())
}

#[tokio::test]
async fn a_request_that_waits_for_its_next_attempt_is_evaluated_after_a_restart() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (monitor, key) =
        seed_monitor_with_key(&pool, project, &ungrouped_body_steps(), UP, &secret).await?;
    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let (store, domain_state) = build_domain(&pool);
    let evaluator = build_evaluator(&pool, Arc::new(CoreStatusWriter::new(domain_state)), None)?;
    let does_not_answer = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(1))
        .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;

    // Each server has stores and workers of its own. The first finds no database when it is to
    // evaluate the request, and is stopped before it tries again.
    for (monitors, answers, status) in [(&does_not_answer, false, UP), (&pool, true, DOWN)] {
        let pending_store =
            IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
        let job = pending_job(
            &pool,
            monitors,
            &evaluator,
            &key_secrets,
            pending_store.clone(),
        );
        let runtime = build_worker_runtime(&pool, &[job]).await?;
        if !answers {
            let request = request_saying(&key, "down");
            pending_store.push(&key, "r1", &request, None).await?;
            PgMonitorIngestQueueSink::new(pool.clone())
                .enqueue(&incoming_request_pending_job(&hash, None, Duration::ZERO))
                .await?;
        }
        assert!(matches!(
            runtime.process_next_job(QUEUE).await?,
            Some(JobProcessOutcome::OneOff { succeeded, .. }) if succeeded == answers
        ));
        assert_eq!(status_of(&store, monitor).await?, status);
        assert_eq!(pending_store.has_pending(&hash).await?, !answers);
        assert_eq!(queued_pending_jobs(&pool).await?, i64::from(!answers));
        sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = now() WHERE "status" = 'queued'"#)
            .execute(&pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn heartbeat_sweep_uses_valkey_arrivals_skip_cache_grace_lock_renewal_and_queue_fanout(
) -> TestResult {
    ou_testkit::trace_everything();
    let Some((_pg_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey) = connect_valkey().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let secret = format!("enc-{}", Uuid::new_v4());
    let key_secrets = KeySecrets::new(secret.clone(), None);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let steps = heartbeat_steps(1);

    let now = Utc::now();
    // Monitor A: PG looks silent (5 min ago), BUT Valkey received-at store recorded arrival 10s ago!
    let (mon_a, key_a) = seed_monitor_with_key(&pool, project, &steps, UP, &secret).await?;
    // Monitor B: Silent 5 min ago in PG AND no newer Valkey arrival -> should flip DOWN!
    let (mon_b, key_b) = seed_monitor_with_key(&pool, project, &steps, UP, &secret).await?;
    for mon in [mon_a, mon_b] {
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#,
        )
        .bind(mon)
        .bind(json!({ "incomingRequestReceivedAt": iso(now - ChronoDuration::minutes(5)) }))
        .execute(&pool)
        .await?;
    }

    let received_at_store = IncomingRequestReceivedAtStore::valkey(valkey.client().clone());
    // Seed keeping-since in the past (>1m ago) so restart grace is NOT active during the main check.
    let old_keeping_since = now - ChronoDuration::minutes(10);
    let _: () = valkey
        .client()
        .set(
            "incoming-request-received-at-keeping-since",
            old_keeping_since.timestamp_millis().to_string(),
            None,
            None,
            false,
        )
        .await?;

    // Track Monitor A and advance its edge arrival to 10s ago.
    received_at_store
        .track(Some(&key_a), now - ChronoDuration::minutes(5))
        .await;
    received_at_store
        .advance_if_tracked(&key_a, now - ChronoDuration::seconds(10))
        .await;

    let (store, domain_state) = build_domain(&pool);
    let cache: Arc<dyn CacheBackend> = Arc::clone(&valkey) as Arc<dyn CacheBackend>;
    let lock: Arc<dyn DistributedLock> = Arc::clone(&valkey) as Arc<dyn DistributedLock>;
    let evaluator = build_evaluator(
        &pool,
        Arc::new(CoreStatusWriter::new(domain_state)),
        Some(Arc::clone(&cache)),
    )?;
    let renew_calls = Arc::new(AtomicUsize::new(0));
    let sink: Arc<dyn MonitorIngestQueueSink> =
        Arc::new(PgMonitorIngestQueueSink::new(pool.clone()));

    let sweep_queued = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::clone(&cache),
        Arc::clone(&lock),
    )
    .with_known_keys(KnownKeys::new(Arc::clone(&cache)), key_secrets.clone())
    .with_received_at_store(received_at_store.clone())
    .with_sweep_queue(Arc::clone(&sink))
    .with_lock_renewer(Arc::new(CountingRenewer {
        calls: Arc::clone(&renew_calls),
    }));

    // 1. Bulk fan-out onto MonitorIngest (`inline_only = false`):
    let ctx = sweep_context(JobDeadline::none());
    let outcome = sweep_queued.sweep(&ctx, now).await?;
    assert_eq!(
        outcome,
        SweepOutcome {
            skipped: false,
            judged: 2,
            dispatched_to_queue: 2,
        }
    );

    // Verify 2 deduplicated `monitor-sweep-evaluation` jobs sit on MonitorIngest.
    let queued_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "payload"->>'jobName', "waiting_dedup_key" FROM "ou_jobs"
           WHERE "queue" = 'MonitorIngest' AND "status" = 'queued' ORDER BY "id" ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(queued_rows.len(), 2);
    assert!(queued_rows
        .iter()
        .all(|(name, dedup)| name == jobs::MONITOR_SWEEP_EVALUATION
            && dedup
                .as_deref()
                .is_some_and(|k| k.starts_with("monitor-sweep-incoming-request-"))));

    // Run both dispatched jobs via WorkerRuntime with MonitorSweepEvaluationJob!
    let sweep_eval_job: Arc<dyn IngestJob> =
        Arc::new(MonitorSweepEvaluationJob::new(evaluator.clone()));
    let runtime = build_worker_runtime(&pool, &[sweep_eval_job]).await?;
    for _ in 0..2 {
        let processed = runtime.process_next_job(QUEUE).await?;
        assert!(matches!(
            processed,
            Some(JobProcessOutcome::OneOff {
                ref job_name,
                succeeded: true,
                ..
            }) if job_name == jobs::MONITOR_SWEEP_EVALUATION
        ));
    }

    // Monitor A stayed UP thanks to Valkey arrival 10s ago; Monitor B flipped DOWN!
    assert_eq!(
        status_of(&store, mon_a).await?,
        UP,
        "Valkey arrival 10s ago must keep Monitor A UP even though PG says 5m ago"
    );
    assert_eq!(
        status_of(&store, mon_b).await?,
        DOWN,
        "Monitor B had no arrival in 5m and must flip DOWN via MonitorSweepEvaluationJob"
    );

    // 2. Immediate second sweep tick: MonitorHeartbeatState::can_skip_evaluation_batch
    //    must skip Monitor A (evaluated with fresh arrival within 1m window), while
    //    Monitor B (silent 5m >= 1m window) is still checked (judged == 1, NOT 2)!
    let ctx2 = sweep_context(JobDeadline::none());
    let outcome2 = sweep_queued
        .sweep(&ctx2, now + ChronoDuration::seconds(15))
        .await?;
    assert_eq!(
        outcome2,
        SweepOutcome {
            skipped: false,
            judged: 1,
            dispatched_to_queue: 1,
        },
        "second sweep 15s later must skip fresh Monitor A via can_skip_evaluation_batch"
    );

    // 3. MONITOR_SWEEP_INLINE_ONLY=true evaluates due monitors inline with 0 queue dispatch!
    let (mon_c, key_c) = seed_monitor_with_key(&pool, project, &steps, UP, &secret).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#)
        .bind(mon_c)
        .bind(json!({ "incomingRequestReceivedAt": iso(now - ChronoDuration::minutes(5)) }))
        .execute(&pool)
        .await?;

    let sweep_inline = sweep_queued.clone().with_inline_only(true);
    let ctx3 = sweep_context(JobDeadline::none());
    let outcome3 = sweep_inline
        .sweep(&ctx3, now + ChronoDuration::seconds(20))
        .await?;
    assert_eq!(outcome3.dispatched_to_queue, 0);
    assert_eq!(
        outcome3.judged, 2,
        "mon_b and mon_c evaluated inline; mon_a skipped"
    );
    assert_eq!(status_of(&store, mon_c).await?, DOWN);

    // 4. Valkey starts empty: it keeps the arrivals since 5 seconds. Those of the half minute after
    //    the last one that was written to its monitor may not be known, so that one is left alone.
    //    One that is silent for longer is noticed at once, but for the one whose request waits.
    let recent_keeping = now + ChronoDuration::seconds(25);
    let swept_at = recent_keeping + ChronoDuration::seconds(5);
    let mut silent = Vec::new();
    for seconds in [75, 300, 300] {
        let (monitor, key) = seed_monitor_with_key(&pool, project, &steps, UP, &secret).await?;
        let received_at = iso(swept_at - ChronoDuration::seconds(seconds));
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(json!({ "incomingRequestReceivedAt": received_at }))
        .execute(&pool)
        .await?;
        silent.push((monitor, key));
    }
    let [(mon_d, key_d), (mon_e, key_e), (mon_f, key_f)] = &silent[..] else {
        return Err("three monitors".into());
    };
    let pending =
        IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
    pending
        .push(key_f, "r1", &request_saying(key_f, "up"), None)
        .await?;
    let _: () = valkey
        .client()
        .set(
            "incoming-request-received-at-keeping-since",
            recent_keeping.timestamp_millis().to_string(),
            None,
            None,
            false,
        )
        .await?;
    let ctx4 = sweep_context(JobDeadline::none());
    let outcome4 = sweep_inline
        .with_pending_store(pending)
        .sweep(&ctx4, swept_at)
        .await?;
    assert_eq!(outcome4.judged, 3, "mon_b and mon_c again, and mon_e");
    for (monitor, status) in [(mon_d, UP), (mon_e, DOWN), (mon_f, UP)] {
        assert_eq!(status_of(&store, *monitor).await?, status);
    }
    assert_eq!(queued_pending_jobs(&pool).await?, 1, "mon_f's request");

    // Clean up Valkey keys created by this test.
    let del_keys: Vec<String> = [&key_a, &key_b, &key_c, key_d, key_e, key_f]
        .into_iter()
        .filter_map(|k| IncomingRequestReceivedAtStore::redis_key(k))
        .collect();
    if !del_keys.is_empty() {
        let _: i64 = valkey.client().del(del_keys).await?;
    }
    Ok(())
}

/// The evaluator of a server without Valkey as it starts: it remembers nothing yet.
fn just_started(
    pool: &PgPool,
    domain_state: &Arc<CoreDomainState>,
) -> Result<(PgMonitorEvaluator, Arc<LocalCacheBackend>), Box<dyn Error>> {
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let status = Arc::new(CoreStatusWriter::new(Arc::clone(domain_state)));
    let evaluator = build_evaluator(
        pool,
        status,
        Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
    )?;
    Ok((evaluator, cache))
}

#[tokio::test]
async fn a_server_that_reported_until_a_restart_is_not_offline_after_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (store, domain_state) = build_domain(&pool);

    for (seconds_ago, status) in [(185, UP), (290, UP), (301, DOWN)] {
        let (monitor, _) =
            seed_monitor_with_key(&pool, project, &server_steps(), UP, "secret").await?;
        sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = 'Server' WHERE "_id" = $1"#)
            .bind(monitor)
            .execute(&pool)
            .await?;

        // Its agent reports every minute, and only the first of these reports is written to its
        // row.
        let (before, _) = just_started(&pool, &domain_state)?;
        let first_report = Utc::now() - ChronoDuration::seconds(seconds_ago);
        for seconds in [0, 59, 118] {
            let at = first_report + ChronoDuration::seconds(seconds);
            let report = json!({
                "monitorId": monitor.to_string(),
                "projectId": project.to_string(),
                "hostname": "web-1",
                "requestReceivedAt": iso(at),
            });
            before.evaluate_server_monitor(&report, None, at).await?;
        }
        let written: DateTime<Utc> = sqlx::query_scalar(
            r#"SELECT "serverMonitorRequestReceivedAt" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&pool)
        .await?;
        assert_eq!(iso(written), iso(first_report));

        let (after, cache) = just_started(&pool, &domain_state)?;
        let check = CheckServerOnlineStatusExecutor::new(
            pool.clone(),
            after,
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            cache,
        );
        look_for_silent_servers(&check, JobDeadline::none()).await?;
        assert_eq!(status_of(&store, monitor).await?, status, "{seconds_ago} s");
    }
    Ok(())
}

#[tokio::test]
async fn an_overdue_heartbeat_is_noticed_right_after_a_restart() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (store, domain_state) = build_domain(&pool);
    let (evaluator, cache) = just_started(&pool, &domain_state)?;
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        cache,
    )
    .with_received_at_store(IncomingRequestReceivedAtStore::in_memory())
    .with_inline_only(true);

    // A request every 10 minutes is expected, and what comes is written every 2 minutes.
    let now = Utc::now();
    let mut monitors = Vec::new();
    for seconds_ago in [721, 719] {
        let (monitor, _) =
            seed_monitor_with_key(&pool, project, &heartbeat_steps(10), UP, "secret").await?;
        let received_at = now - ChronoDuration::seconds(seconds_ago);
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(json!({ "incomingRequestReceivedAt": iso(received_at) }))
        .execute(&pool)
        .await?;
        monitors.push(monitor);
    }
    for (seconds, statuses) in [(0, [DOWN, UP]), (2, [DOWN, DOWN])] {
        sweep
            .sweep(
                &sweep_context(JobDeadline::none()),
                now + ChronoDuration::seconds(seconds),
            )
            .await?;
        for (monitor, status) in monitors.iter().zip(statuses) {
            assert_eq!(status_of(&store, *monitor).await?, status, "{seconds} s");
        }
    }
    Ok(())
}

/// A request that was kept before its cookies were left out tells the monitor's project nothing of
/// them, also where the text of an incident asks for them.
#[tokio::test]
async fn an_incident_says_nothing_of_the_cookies_that_were_kept_before() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, severity, _) = seed_project_with_statuses(&pool).await?;
    let (store, domain_state) = build_domain(&pool);
    let (evaluator, cache) = just_started(&pool, &domain_state)?;
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        cache,
    )
    .with_received_at_store(IncomingRequestReceivedAtStore::in_memory())
    .with_inline_only(true);
    let now = Utc::now();
    let mut steps = heartbeat_steps(10);
    let offline = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"][0]["value"];
    offline["createIncidents"] = json!(true);
    offline["incidents"] = json!([{
        "id": "inc-tpl-1",
        "title": "Silent: {{requestHeaders.host}}",
        "description": "Kept: {{requestHeaders.cookie}}",
        "incidentSeverityId": severity.to_string(),
        "autoResolveIncident": true
    }]);
    let (monitor, _) = seed_monitor_with_key(&pool, project, &steps, UP, "secret").await?;
    sqlx::query(r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(json!({
            "incomingRequestReceivedAt": iso(now - ChronoDuration::hours(1)),
            "requestMethod": "GET",
            "requestHeaders": { "host": "shop.test", "cookie": "user-token=kept-before" }
        }))
        .execute(&pool)
        .await?;
    sweep
        .sweep(&sweep_context(JobDeadline::none()), now)
        .await?;
    assert_eq!(status_of(&store, monitor).await?, DOWN);
    let (title, description): (String, String) =
        sqlx::query_as(r#"SELECT "title", "description" FROM "Incident""#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(title, "Silent: shop.test");
    assert!(
        description.starts_with("Kept: ") && !description.contains("kept-before"),
        "{description}"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_that_comes_while_the_check_for_silence_waits_is_no_silence() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, _, _) = seed_project_with_statuses(&pool).await?;
    let (store, domain_state) = build_domain(&pool);
    let (evaluator, cache) = just_started(&pool, &domain_state)?;
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        cache,
    )
    .with_received_at_store(IncomingRequestReceivedAtStore::in_memory())
    .with_sweep_queue(Arc::new(PgMonitorIngestQueueSink::new(pool.clone())));
    let job: Arc<dyn IngestJob> = Arc::new(MonitorSweepEvaluationJob::new(evaluator));
    let worker = build_worker_runtime(&pool, &[job]).await?;

    let now = Utc::now();
    let latest_came = |monitor: Uuid, minutes_ago: i64| {
        let received_at = now - ChronoDuration::minutes(minutes_ago);
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(json!({ "incomingRequestReceivedAt": iso(received_at) }))
    };
    let mut monitors = Vec::new();
    for _ in 0..2 {
        let (monitor, _) =
            seed_monitor_with_key(&pool, project, &heartbeat_steps(1), UP, "secret").await?;
        latest_came(monitor, 5).execute(&pool).await?;
        monitors.push(monitor);
    }
    let context = sweep_context(JobDeadline::none());
    let swept = sweep.sweep(&context, now).await?;
    assert_eq!(swept.dispatched_to_queue, 2);

    latest_came(monitors[0], 0).execute(&pool).await?;
    for _ in &monitors {
        assert!(worker.process_next_job(QUEUE).await?.is_some());
    }
    for (monitor, status) in monitors.into_iter().zip([UP, DOWN]) {
        assert_eq!(status_of(&store, monitor).await?, status);
    }
    Ok(())
}
