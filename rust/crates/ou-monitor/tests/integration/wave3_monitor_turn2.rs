//! Live-datastore integration tests for Wave 3 Track `w3-monitor` Turn 2
//! (`incoming-request-and-heartbeat-parity`):
//! - #14210: `MonitorRecordEvidence.toStoredLatestRequest` (`keepResponseContent`,
//!   redacted headers/body, Amazon SNS & Azure Event Grid confirmation preservation)
//! - #14208: `ReceivingCoverage` & `ReceivingSilence` (`InstanceReceivingPeriod`,
//!   `InstanceIngestLossPeriod`, `ou_jobs` ingest backlog, `CheckHeartbeat` &
//!   `CheckServerOnlineStatusExecutor` outage grace)
//! - #14209: `SecretGate` shared 60 s Valkey policy/labels cache + per-process
//!   signing-secret values cache
//! - #14211: `MonitorEvaluationSummary` persisted on `Monitor.incomingMonitorRequest`
//!   and ClickHouse `MonitorLogV4`
//! - #14213: Paused monitor incoming requests & server reports listed as
//!   `not-evaluated` in `MonitorLogV4` while preserving arrival timestamps
//! - #14215: `Monitor.firstMeasuredAt` truncated to millisecond precision and
//!   announced exactly once via `RealtimeEventEmitter`

use crate::silent_servers::look_for_silent_servers;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, RealtimeEvent, RealtimeEventEmitter, SqlxPgExecutor};
use ou_domain_core::{CoreDomainConfig, CoreDomainState, MonitorStore, PgCoreStore};
use ou_jobs::PgJobQueue;
use ou_monitor::criteria::{judge_step_async, AsyncJudgeContext, JudgedMonitor};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::edge::{kept_labels_key, kept_policy_key, EdgeKeys};
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::heartbeat_state::MonitorHeartbeatState;
use ou_monitor::incoming_jobs::{CheckHeartbeat, IncomingRequestJob, CHECK_HEARTBEAT};
use ou_monitor::incoming_request::{iso_time, object_id_json, to_millisecond, INCOMING_REQUEST};
use ou_monitor::incoming_secrets::{hash_secret, SecretGate, SecretVerdict};
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::monitor_log::{ClickHouseMonitorLogWriter, MonitorLogRecord, MonitorLogWriter};
use ou_monitor::receiving_coverage::{
    get_receiving_ms, oldest_waiting_ingest_job, record_receiving_heartbeat_at, ReceivingCoverage,
    ReceivingGapReason,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, ServerMonitorIngestJob};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const UP_STATUS_ID: &str = "c0ffee00-0000-4000-8000-0000000000bb";
const DOWN_STATUS_ID: &str = "c0ffee00-0000-4000-8000-0000000000aa";

fn parse_id(raw: &str) -> Result<Uuid, Box<dyn Error>> {
    Ok(Uuid::parse_str(raw)?)
}

fn test_secrets() -> (String, KeySecrets) {
    let secret = "wave3-turn2-encryption-secret".to_string();
    (secret.clone(), KeySecrets::new(secret, None))
}

fn domain_state(pool: &PgPool) -> (Arc<PgCoreStore>, Arc<CoreDomainState>) {
    domain_state_on(PgCoreStore::new(pool.clone()))
}

fn domain_state_on(store: PgCoreStore) -> (Arc<PgCoreStore>, Arc<CoreDomainState>) {
    let store = Arc::new(store);
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "wave3-", "turn2-", "test"
    )));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    ));
    (store, state)
}

fn make_evaluator(pool: &PgPool, state: &Arc<CoreDomainState>) -> PgMonitorEvaluator {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let records = MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new());
    PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(CoreStatusWriter::new(Arc::clone(state))),
        records,
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_receiving_coverage(ReceivingCoverage::new(pool.clone()).without_cache())
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn Error>> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Turn2 Project', $2)"#,
    )
    .bind(project_id)
    .bind(format!("turn2-project-{project_id}"))
    .execute(pool)
    .await?;

    for (status_id, name, operational) in [
        (DOWN_STATUS_ID, "Offline", false),
        (UP_STATUS_ID, "Operational", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
               VALUES ($1, 1, $2, $3, $3, '#00ff00', 1, $4)"#,
        )
        .bind(parse_id(status_id)?)
        .bind(project_id)
        .bind(name)
        .bind(operational)
        .execute(pool)
        .await?;
    }
    Ok(project_id)
}

fn heartbeat_steps(window_minutes: i64) -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": { "_type": "ObjectID", "value": UP_STATUS_ID },
            "monitorStepsInstanceArray": [
                {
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
                                            "id": "crit-offline",
                                            "name": "Offline",
                                            "filterCondition": "Any",
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": { "_type": "ObjectID", "value": DOWN_STATUS_ID },
                                            "createIncidents": false,
                                            "createAlerts": false,
                                            "filters": [
                                                {
                                                    "checkOn": "Incoming Request",
                                                    "filterType": "Not Recieved In Minutes",
                                                    "value": window_minutes
                                                }
                                            ]
                                        }
                                    },
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "crit-online",
                                            "name": "Online",
                                            "filterCondition": "Any",
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": { "_type": "ObjectID", "value": UP_STATUS_ID },
                                            "createIncidents": false,
                                            "createAlerts": false,
                                            "filters": [
                                                {
                                                    "checkOn": "Incoming Request",
                                                    "filterType": "Recieved In Minutes",
                                                    "value": window_minutes
                                                }
                                            ]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        }
    })
}

fn server_online_steps() -> Value {
    json!({
        "_type": "MonitorSteps",
        "value": {
            "defaultMonitorStatusId": { "_type": "ObjectID", "value": UP_STATUS_ID },
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "id": "step-server-1",
                        "monitorCriteria": {
                            "_type": "MonitorCriteria",
                            "value": {
                                "monitorCriteriaInstanceArray": [
                                    {
                                        "_type": "MonitorCriteriaInstance",
                                        "value": {
                                            "id": "crit-server-offline",
                                            "name": "Server Offline",
                                            "filterCondition": "Any",
                                            "changeMonitorStatus": true,
                                            "monitorStatusId": { "_type": "ObjectID", "value": DOWN_STATUS_ID },
                                            "createIncidents": false,
                                            "createAlerts": false,
                                            "filters": [
                                                {
                                                    "checkOn": "Is Online",
                                                    "filterType": "False"
                                                }
                                            ]
                                        }
                                    }
                                ]
                            }
                        }
                    }
                }
            ]
        }
    })
}

async fn seed_monitor(
    pool: &PgPool,
    project_id: Uuid,
    mtype: &str,
    steps: &Value,
    status_id: &str,
    keep_response_content: bool,
) -> Result<Uuid, Box<dyn Error>> {
    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "keepResponseContent")
           VALUES ($1, 1, $2, $3, $3, $4, $5, $6, $7)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("turn2-mon-{monitor_id}"))
    .bind(mtype)
    .bind(parse_id(status_id)?)
    .bind(steps)
    .bind(keep_response_content)
    .execute(pool)
    .await?;
    Ok(monitor_id)
}

async fn give_incoming_key(
    pool: &PgPool,
    monitor_id: Uuid,
    secret: &str,
) -> Result<String, sqlx::Error> {
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"UPDATE "Monitor" SET "incomingRequestSecretKey" = $2, "incomingRequestSecretKeyHash" = $3 WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .bind(encrypt(&key, secret))
    .bind(legacy_hash_bare(&key, secret))
    .execute(pool)
    .await?;
    Ok(key)
}

async fn give_server_key(
    pool: &PgPool,
    monitor_id: Uuid,
    secret: &str,
) -> Result<String, sqlx::Error> {
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"UPDATE "Monitor" SET "serverMonitorSecretKey" = $2, "serverMonitorSecretKeyHash" = $3 WHERE "_id" = $1"#,
    )
    .bind(monitor_id)
    .bind(encrypt(&key, secret))
    .bind(legacy_hash_bare(&key, secret))
    .execute(pool)
    .await?;
    Ok(key)
}

/// Captures `MonitorLogV4` rows in memory for deterministic assertions.
#[derive(Debug, Default, Clone)]
pub(super) struct RecordingLogWriter {
    pub(super) rows: Arc<Mutex<Vec<Value>>>,
}

#[async_trait]
impl MonitorLogWriter for RecordingLogWriter {
    async fn write_log(&self, record: &MonitorLogRecord) -> Result<(), String> {
        self.rows.lock().push(record.to_clickhouse_row());
        Ok(())
    }
}

/// Captures `RealtimeEvent` emissions in memory for #14215 assertions.
#[derive(Debug, Default, Clone)]
struct RecordingRealtimeEmitter {
    events: Arc<Mutex<Vec<RealtimeEvent>>>,
}

#[async_trait]
impl RealtimeEventEmitter for RecordingRealtimeEmitter {
    async fn emit_realtime(&self, event: RealtimeEvent) {
        self.events.lock().push(event);
    }
}

/// Isolated temporary ClickHouse database supporting both clustered CI ClickHouse
/// and local single-node ClickHouse (`127.0.0.1:58123`).
struct TestClickHouse {
    client: ClickHouseClient,
    admin: ClickHouseClient,
    db_name: String,
}

impl TestClickHouse {
    async fn open() -> Result<Option<Self>, Box<dyn Error>> {
        let Ok(url) = std::env::var("OU_TEST_CLICKHOUSE_URL") else {
            return Ok(None);
        };
        let url = url.trim().to_string();
        if url.is_empty() {
            return Ok(None);
        }
        let db_name = format!("ou_w3_t2_{}", Uuid::new_v4().simple());
        let mut admin_cfg = ClickHouseConfig::new(url.clone());
        admin_cfg.database = "default".to_string();
        let admin = ClickHouseClient::new(admin_cfg)?;
        admin
            .execute(&format!("CREATE DATABASE IF NOT EXISTS {db_name}"))
            .await?;
        let mut cfg = ClickHouseConfig::new(url);
        cfg.database = db_name.clone();
        let client = ClickHouseClient::new(cfg)?;
        client
            .execute(
                r#"CREATE TABLE IF NOT EXISTS MonitorLogV4 (
                    _id String,
                    createdAt DateTime,
                    projectId String,
                    monitorId String,
                    time DateTime64(9),
                    logBody String,
                    retentionDate DateTime
                ) ENGINE = MergeTree()
                ORDER BY (projectId, monitorId, time)"#,
            )
            .await?;
        Ok(Some(Self {
            client,
            admin,
            db_name,
        }))
    }

    async fn cleanup(self) {
        let _ = self
            .admin
            .execute(&format!("DROP DATABASE IF EXISTS {}", self.db_name))
            .await;
    }
}

/// What a condition of an Incoming Request monitor finds in `request`.
async fn judged_by(
    condition: &Value,
    request: &Value,
    now: DateTime<Utc>,
    coverage: &ReceivingCoverage,
) -> Result<Option<String>, Box<dyn Error>> {
    let criteria = json!({
        "_type": "MonitorCriteriaInstance",
        "value": { "id": "c-1", "filterCondition": "All", "filters": [condition] }
    });
    let step = json!({
        "id": "step-1",
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": [criteria] } }
    });
    let steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: INCOMING_REQUEST,
            now,
        },
        project_id: Uuid::new_v4(),
        monitor_id: Uuid::new_v4(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: Some(coverage),
    };
    let step = step.as_object().ok_or("the step")?;
    let (verdict, _) = judge_step_async(&ctx, step, request).await?;
    Ok(verdict.first_met.map(|met| met.root_cause))
}

fn test_worker_ctx() -> WorkerJobContext {
    WorkerJobContext::new(
        CHECK_HEARTBEAT,
        QueueName::WorkerCritical,
        json!({}),
        JobDeadline::with_timeout(Duration::from_secs(60)),
    )
}

// ============================================================================
// #14210: MonitorRecordEvidence.toStoredLatestRequest + Subscription Confirmations
// ============================================================================

#[tokio::test]
async fn issue_14210_readers_copy_keeps_redacted_content_and_subscription_confirmations(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let (_store, state) = domain_state(&pool);
    let evaluator = make_evaluator(&pool, &state);
    let steps = heartbeat_steps(5);

    // 1. keepResponseContent = true: Amazon SNS SubscriptionConfirmation preserves SubscribeURL & Token
    //    while redacting Authorization, X-Api-Key, and Signature, and omitting isResponseContentOmitted.
    let kept_monitor = seed_monitor(
        &pool,
        project,
        INCOMING_REQUEST,
        &steps,
        DOWN_STATUS_ID,
        true,
    )
    .await?;
    let now = Utc::now();
    let sns_url = "https://sns.us-west-2.amazonaws.com/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:AlertsTopic&Token=2336412f37fb687f5d51e6e241d09c805a5a57b30d712f794cc5f6a988666d92";
    let sns_request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(kept_monitor),
        "incomingRequestReceivedAt": iso_time(now),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": {
            "Content-Type": "application/json",
            "Authorization": "Bearer super-secret-jwt-value",
            "X-Api-Key": "sk-secret-api-key-999"
        },
        "requestBody": {
            "Type": "SubscriptionConfirmation",
            "Token": "2336412f37fb687f5d51e6e241d09c805a5a57b30d712f794cc5f6a988666d92",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:AlertsTopic",
            "SubscribeURL": sns_url,
            "Timestamp": "2026-05-01T10:00:00.000Z",
            "Signature": "aws-signature-secret-material"
        }
    });
    evaluator
        .evaluate_incoming_request(&sns_request, None, now)
        .await?;

    let stored_sns: Value =
        sqlx::query_scalar(r#"SELECT "incomingMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(kept_monitor)
            .fetch_one(&pool)
            .await?;

    assert!(stored_sns.get("isResponseContentOmitted").is_none());
    assert_eq!(
        stored_sns["requestHeaders"]["Content-Type"],
        "application/json"
    );
    assert_eq!(stored_sns["requestHeaders"]["Authorization"], "[REDACTED]");
    assert_eq!(stored_sns["requestHeaders"]["X-Api-Key"], "[REDACTED]");
    assert_eq!(stored_sns["requestBody"]["SubscribeURL"], sns_url);
    assert_eq!(
        stored_sns["requestBody"]["Token"],
        "2336412f37fb687f5d51e6e241d09c805a5a57b30d712f794cc5f6a988666d92"
    );
    assert_eq!(stored_sns["requestBody"]["Signature"], "[REDACTED]");

    // 2. keepResponseContent = true: Azure Event Grid validation preserves validationUrl & validationCode
    //    while redacting unrelated secrets.
    let evg_url = "https://rp-eastus2.eventgrid.azure.net:553/eventsubscriptions/mysub/validate?id=abc&t=2026-05-01T10:00:00Z&apiVersion=2018-05-01-preview&token=azure-evg-token-777";
    let evg_request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(kept_monitor),
        "incomingRequestReceivedAt": iso_time(now + ChronoDuration::seconds(5)),
        "checkedAt": iso_time(now + ChronoDuration::seconds(5)),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": { "Content-Type": "application/json" },
        "requestBody": [{
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "topic": "/subscriptions/sub-1/resourceGroups/rg-1",
            "eventTime": "2026-05-01T10:00:00.000Z",
            "data": {
                "validationCode": "512d38b6-c7b8-40c8-89fe-f46f9e9622b6",
                "validationUrl": evg_url,
                "clientSecret": "must-be-redacted"
            }
        }]
    });
    evaluator
        .evaluate_incoming_request(&evg_request, None, now + ChronoDuration::seconds(5))
        .await?;

    let stored_evg: Value =
        sqlx::query_scalar(r#"SELECT "incomingMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(kept_monitor)
            .fetch_one(&pool)
            .await?;

    assert!(stored_evg.get("isResponseContentOmitted").is_none());
    assert_eq!(
        stored_evg["requestBody"][0]["data"]["validationUrl"],
        evg_url
    );
    assert_eq!(
        stored_evg["requestBody"][0]["data"]["validationCode"],
        "512d38b6-c7b8-40c8-89fe-f46f9e9622b6"
    );
    assert_eq!(
        stored_evg["requestBody"][0]["data"]["clientSecret"],
        "[REDACTED]"
    );

    // 3. Spoofed non-AWS host is NOT treated as a confirmation: Token & SubscribeURL token are redacted.
    let spoofed_request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(kept_monitor),
        "incomingRequestReceivedAt": iso_time(now + ChronoDuration::seconds(10)),
        "checkedAt": iso_time(now + ChronoDuration::seconds(10)),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": {},
        "requestBody": {
            "Type": "SubscriptionConfirmation",
            "Token": "evil-token-must-hide",
            "TopicArn": "arn:aws:sns:us-west-2:123456789012:AlertsTopic",
            "SubscribeURL": "https://sns.us-west-2.amazonaws.com.attacker.test/?Action=ConfirmSubscription&TopicArn=arn:aws:sns:us-west-2:123456789012:AlertsTopic&Token=evil-token-must-hide"
        }
    });
    evaluator
        .evaluate_incoming_request(&spoofed_request, None, now + ChronoDuration::seconds(10))
        .await?;

    let stored_spoofed: Value =
        sqlx::query_scalar(r#"SELECT "incomingMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(kept_monitor)
            .fetch_one(&pool)
            .await?;

    assert_eq!(stored_spoofed["requestBody"]["Token"], "[REDACTED]");
    assert!(
        !stored_spoofed["requestBody"]["SubscribeURL"]
            .as_str()
            .unwrap_or_default()
            .contains("evil-token-must-hide"),
        "spoofed URL token must be redacted: {}",
        stored_spoofed["requestBody"]["SubscribeURL"]
    );

    // 4. keepResponseContent = false: omits headers & body and sets isResponseContentOmitted: true
    //    while incomingMonitorRequestAsReceived retains raw content for heartbeat re-evaluation.
    let omitted_monitor = seed_monitor(
        &pool,
        project,
        INCOMING_REQUEST,
        &steps,
        DOWN_STATUS_ID,
        false,
    )
    .await?;
    let omitted_req = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(omitted_monitor),
        "incomingRequestReceivedAt": iso_time(now),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": { "X-Custom": "visible-only-as-received" },
        "requestBody": { "status": "ok" }
    });
    evaluator
        .evaluate_incoming_request(&omitted_req, None, now)
        .await?;

    let row = sqlx::query(
        r#"SELECT "incomingMonitorRequest", "incomingMonitorRequestAsReceived"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(omitted_monitor)
    .fetch_one(&pool)
    .await?;
    let readers: Value = row.try_get("incomingMonitorRequest")?;
    let as_received: Value = row.try_get("incomingMonitorRequestAsReceived")?;

    assert_eq!(readers["isResponseContentOmitted"], true);
    assert!(readers.get("requestHeaders").is_none());
    assert!(readers.get("requestBody").is_none());
    assert_eq!(as_received["requestBody"]["status"], "ok");
    assert_eq!(
        as_received["requestHeaders"]["X-Custom"],
        "visible-only-as-received"
    );

    Ok(())
}

// ============================================================================
// #14211: evaluationSummary persisted on Monitor.incomingMonitorRequest & MonitorLogV4
// ============================================================================

#[tokio::test]
async fn issue_14211_incoming_request_persists_evaluation_summary_in_pg_and_clickhouse(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let (_store, state) = domain_state(&pool);
    let steps = heartbeat_steps(5);
    let monitor_id = seed_monitor(
        &pool,
        project,
        INCOMING_REQUEST,
        &steps,
        DOWN_STATUS_ID,
        true,
    )
    .await?;

    let ch = TestClickHouse::open().await?;
    let recorded_logs = RecordingLogWriter::default();
    let evaluator = if let Some(ref ch_env) = ch {
        make_evaluator(&pool, &state).with_monitor_log_writer(Arc::new(
            ClickHouseMonitorLogWriter::new(ch_env.client.clone()),
        ))
    } else {
        make_evaluator(&pool, &state).with_monitor_log_writer(Arc::new(recorded_logs.clone()))
    };

    let now = Utc::now();
    let request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(monitor_id),
        "incomingRequestReceivedAt": iso_time(now - ChronoDuration::seconds(20)),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": { "Content-Type": "application/json" },
        "requestBody": { "service": "billing", "ok": true }
    });
    let evaluation = evaluator
        .evaluate_incoming_request(&request, None, now)
        .await?;
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(UP_STATUS_ID));

    // 1. Monitor.incomingMonitorRequest carries evaluationSummary.
    let readers: Value =
        sqlx::query_scalar(r#"SELECT "incomingMonitorRequest" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;

    let pg_summary = &readers["evaluationSummary"];
    assert!(pg_summary["evaluatedAt"].is_string());
    assert!(pg_summary["durationInMs"].is_number());
    let criteria_results = pg_summary["criteriaResults"]
        .as_array()
        .ok_or("criteriaResults array")?;
    assert_eq!(criteria_results.len(), 2);
    assert_eq!(criteria_results[0]["criteriaName"], "Offline");
    assert_eq!(criteria_results[0]["met"], false);
    assert_eq!(criteria_results[1]["criteriaName"], "Online");
    assert_eq!(criteria_results[1]["met"], true);

    let events = pg_summary["events"].as_array().ok_or("events array")?;
    let says_status = |event: &Value| {
        event["type"] == "monitor-status-changed" && event["title"] == "Monitor status updated"
    };
    assert!(
        events.iter().any(says_status),
        "expected monitor-status-changed event in PG evaluationSummary: {events:?}"
    );

    // 2. MonitorLogV4.logBody also carries evaluationSummary and redacted requestBody.
    let log_body: Value = if let Some(ch_env) = ch {
        let rows: Vec<Value> = ch_env
            .client
            .query_json_rows(&format!(
                "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{monitor_id}'"
            ))
            .await?;
        assert_eq!(rows.len(), 1);
        let raw_body = rows[0]["logBody"].as_str().ok_or("logBody string")?;
        let parsed: Value = serde_json::from_str(raw_body)?;
        ch_env.cleanup().await;
        parsed
    } else {
        let rows = recorded_logs.rows.lock();
        assert_eq!(rows.len(), 1);
        let raw_body = rows[0]["logBody"].as_str().ok_or("logBody string")?;
        serde_json::from_str(raw_body)?
    };

    assert_eq!(log_body["requestBody"]["service"], "billing");
    assert_eq!(
        log_body["evaluationSummary"]["criteriaResults"][1]["criteriaName"],
        "Online"
    );
    assert_eq!(
        log_body["evaluationSummary"]["criteriaResults"][1]["met"],
        true
    );
    assert!(log_body["evaluationSummary"]["events"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(says_status)));

    Ok(())
}

// ============================================================================
// #14213: Paused Monitors Listed as `not-evaluated` + Preserving Arrivals
// ============================================================================

#[tokio::test]
async fn issue_14213_paused_monitors_record_not_evaluated_and_preserve_arrivals() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = test_secrets();
    let project = seed_project(&pool).await?;
    let (store, state) = domain_state(&pool);
    let steps = heartbeat_steps(2);

    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
    let recorded_logs = RecordingLogWriter::default();
    let ch = TestClickHouse::open().await?;
    let evaluator = if let Some(ref ch_env) = ch {
        make_evaluator(&pool, &state)
            .with_cache(Arc::clone(&cache))
            .with_monitor_log_writer(Arc::new(ClickHouseMonitorLogWriter::new(
                ch_env.client.clone(),
            )))
    } else {
        make_evaluator(&pool, &state)
            .with_cache(Arc::clone(&cache))
            .with_monitor_log_writer(Arc::new(recorded_logs.clone()))
    };

    let incoming_job = IncomingRequestJob::new(
        evaluator.clone(),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    );
    let server_job = ServerMonitorIngestJob::new(
        evaluator.clone(),
        MonitorKeys::new(pool.clone(), secrets.clone()),
    );

    // Test all four pause reasons on Incoming Request monitors (including keepResponseContent=false).
    let pause_cases = [
        (
            "disableActiveMonitoringBecauseOfManualIncident",
            "ManualIncident",
            "Not evaluated: monitoring is paused by an incident",
            true,
        ),
        (
            "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
            "ScheduledMaintenance",
            "Not evaluated: monitoring is paused for scheduled maintenance",
            true,
        ),
        (
            "disableActiveMonitoring",
            "Disabled",
            "Not evaluated: monitoring is turned off",
            false,
        ),
        (
            "isArchived",
            "Archived",
            "Not evaluated: the monitor is archived",
            true,
        ),
    ];

    let now = Utc::now();
    let mut manual_incident_monitor = Uuid::nil();

    for (column, expected_reason, expected_title, keep_content) in pause_cases {
        let mid = seed_monitor(
            &pool,
            project,
            INCOMING_REQUEST,
            &steps,
            UP_STATUS_ID,
            keep_content,
        )
        .await?;
        if expected_reason == "ManualIncident" {
            manual_incident_monitor = mid;
            // Make monitor createdAt 15 minutes ago so without the paused arrival,
            // CheckHeartbeat would immediately flip it Offline after unpausing.
            sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = $1"#)
                .bind(mid)
                .bind(now - ChronoDuration::minutes(15))
                .execute(&pool)
                .await?;
        }
        let key = give_incoming_key(&pool, mid, &secret).await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor" SET "{column}" = true WHERE "_id" = $1"#
        )))
        .bind(mid)
        .execute(&pool)
        .await?;

        let payload = json!({
            "secretKey": key,
            "requestMethod": "POST",
            "requestHeaders": {
                "Authorization": "Bearer top-secret",
                "X-Trace": "trace-42"
            },
            "requestBody": {
                "echoKey": format!("url-key={key}"),
                "status": "paused-webhook"
            },
            "ingestionTimestamp": iso_time(now - ChronoDuration::seconds(30))
        });

        let applied = incoming_job.apply_at(&payload, now).await?;
        assert_eq!(applied, None);

        // Kept as the monitor's latest request, without its key. The monitor was not checked.
        let (as_received, checked_at): (Option<Value>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "incomingMonitorRequestAsReceived", "incomingRequestMonitorHeartbeatCheckedAt"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(mid)
        .fetch_one(&pool)
        .await?;
        let as_received = as_received.ok_or("the request as received")?;
        assert_eq!(as_received["requestBody"]["status"], "paused-webhook");
        assert!(!as_received.to_string().contains(&key));
        assert_eq!(checked_at, None);

        // Internal heartbeat sweep re-check while paused must NOT log a duplicate not-evaluated row.
        let own_check = json!({
            "monitorId": object_id_json(mid),
            "projectId": object_id_json(project),
            "incomingRequestReceivedAt": iso_time(now - ChronoDuration::minutes(10)),
            "onlyCheckForIncomingRequestReceivedAt": true,
            "checkedAt": iso_time(now)
        });
        let _ = evaluator
            .evaluate_incoming_request(&own_check, None, now)
            .await;

        let log_body: Value = if let Some(ref ch_env) = ch {
            let rows: Vec<Value> = ch_env
                .client
                .query_json_rows(&format!(
                    "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{mid}'"
                ))
                .await?;
            assert_eq!(
                rows.len(),
                1,
                "expected 1 not-evaluated row for {expected_reason}"
            );
            serde_json::from_str(rows[0]["logBody"].as_str().ok_or("logBody")?)?
        } else {
            let rows = recorded_logs.rows.lock();
            let matching: Vec<&Value> = rows
                .iter()
                .filter(|r| r["monitorId"] == mid.to_string())
                .collect();
            assert_eq!(
                matching.len(),
                1,
                "expected 1 not-evaluated row for {expected_reason}"
            );
            serde_json::from_str(matching[0]["logBody"].as_str().ok_or("logBody")?)?
        };

        assert_eq!(log_body["isNotEvaluated"], true);
        let event = &log_body["evaluationSummary"]["events"][0];
        assert_eq!(event["type"], "not-evaluated");
        assert_eq!(event["notEvaluatedReason"], expected_reason);
        assert_eq!(event["title"], expected_title);
        assert!(!log_body.to_string().contains(&key));

        if keep_content {
            assert!(log_body.get("isResponseContentOmitted").is_none());
            assert_eq!(log_body["requestHeaders"]["Authorization"], "[REDACTED]");
            assert_eq!(log_body["requestHeaders"]["X-Trace"], "trace-42");
            assert_eq!(log_body["requestBody"]["status"], "paused-webhook");
        } else {
            assert_eq!(log_body["isResponseContentOmitted"], true);
            assert!(log_body.get("requestHeaders").is_none());
            assert!(log_body.get("requestBody").is_none());
        }
    }

    // Also verify paused Server monitor logs `not-evaluated` without storing secretKey.
    let paused_server = seed_monitor(
        &pool,
        project,
        monitor_type::SERVER,
        &server_online_steps(),
        UP_STATUS_ID,
        true,
    )
    .await?;
    let server_key = give_server_key(&pool, paused_server, &secret).await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = true WHERE "_id" = $1"#,
    )
    .bind(paused_server)
    .execute(&pool)
    .await?;
    let server_applied = server_job
        .apply(&json!({
            "secretKey": server_key,
            "serverMonitorResponse": {
                "hostname": "web-01",
                "secretKey": server_key,
                "basicInfrastructureMetrics": { "cpuMetrics": { "percentUsed": 12.5 } }
            }
        }))
        .await?;
    assert_eq!(server_applied, None);

    let server_log_body: Value = if let Some(ref ch_env) = ch {
        let rows: Vec<Value> = ch_env
            .client
            .query_json_rows(&format!(
                "SELECT logBody FROM MonitorLogV4 WHERE monitorId = '{paused_server}'"
            ))
            .await?;
        assert_eq!(rows.len(), 1);
        serde_json::from_str(rows[0]["logBody"].as_str().ok_or("logBody")?)?
    } else {
        let rows = recorded_logs.rows.lock();
        let matching: Vec<&Value> = rows
            .iter()
            .filter(|r| r["monitorId"] == paused_server.to_string())
            .collect();
        assert_eq!(matching.len(), 1);
        serde_json::from_str(matching[0]["logBody"].as_str().ok_or("logBody")?)?
    };
    assert_eq!(server_log_body["isNotEvaluated"], true);
    assert_eq!(
        server_log_body["evaluationSummary"]["events"][0]["notEvaluatedReason"],
        "ScheduledMaintenance"
    );
    assert!(!server_log_body.to_string().contains(&server_key));

    // Unpause the ManualIncident monitor and run CheckHeartbeat: because the paused arrival
    // (30 s ago) was preserved in MonitorHeartbeatState, CheckHeartbeat MUST keep it UP!
    sqlx::query(
        r#"UPDATE "Monitor" SET "disableActiveMonitoringBecauseOfManualIncident" = false WHERE "_id" = $1"#,
    )
    .bind(manual_incident_monitor)
    .execute(&pool)
    .await?;

    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let outcome = sweep.sweep(&test_worker_ctx(), now).await?;
    assert!(!outcome.skipped);
    assert_eq!(outcome.judged, 1);

    let status_after = store
        .get_monitor(&manual_incident_monitor.to_string())
        .await?
        .ok_or("monitor status")?
        .current_monitor_status_id;
    assert_eq!(
        status_after, UP_STATUS_ID,
        "preserved paused arrival should prevent post-pause false Offline alert"
    );

    if let Some(ch_env) = ch {
        ch_env.cleanup().await;
    }

    Ok(())
}

// ============================================================================
// #14215: firstMeasuredAt millisecond precision + single realtime announce
// ============================================================================

#[tokio::test]
async fn issue_14215_first_measured_millisecond_precision_and_single_realtime_announce(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let (_store, state) = domain_state(&pool);
    let emitter = Arc::new(RecordingRealtimeEmitter::default());
    let evaluator = make_evaluator(&pool, &state).with_realtime_emitter(emitter.clone());
    let steps = heartbeat_steps(5);
    let monitor_id =
        seed_monitor(&pool, project, INCOMING_REQUEST, &steps, UP_STATUS_ID, true).await?;

    // Timestamp with explicit sub-millisecond microseconds/nanoseconds (456_789 ns extra).
    let base = to_millisecond(Utc::now());
    let precise_now = base
        .with_nanosecond(base.nanosecond() + 456_789)
        .ok_or("valid sub-millisecond timestamp")?;
    assert_ne!(precise_now, to_millisecond(precise_now));

    // 1. Heartbeat sweep check (`onlyCheckForIncomingRequestReceivedAt = true`) is NOT a measurement.
    let sweep_check = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(monitor_id),
        "incomingRequestReceivedAt": iso_time(precise_now),
        "checkedAt": iso_time(precise_now),
        "onlyCheckForIncomingRequestReceivedAt": true
    });
    evaluator
        .evaluate_incoming_request(&sweep_check, None, precise_now)
        .await?;

    let first_before: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "firstMeasuredAt" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(first_before, None);
    assert!(emitter.events.lock().is_empty());

    // 2. First real measurement stamps exact millisecond precision and announces ONCE.
    let real_request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(monitor_id),
        "incomingRequestReceivedAt": iso_time(precise_now),
        "checkedAt": iso_time(precise_now),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": {},
        "requestBody": { "ok": true }
    });
    evaluator
        .evaluate_incoming_request(&real_request, None, precise_now)
        .await?;

    let first_after: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "firstMeasuredAt" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(first_after, Some(to_millisecond(precise_now)));
    assert_eq!(
        first_after.map(|dt| dt.nanosecond() % 1_000_000),
        Some(0),
        "firstMeasuredAt must have zero sub-millisecond fractional digits"
    );

    {
        let events = emitter.events.lock();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].table_name, "Monitor");
        assert_eq!(events[0].event_type, "update");
        assert_eq!(events[0].record_id, monitor_id.to_string());
        assert_eq!(
            events[0].tenant_id.as_deref(),
            Some(project.to_string().as_str())
        );
    }

    // 3. Second real measurement does NOT overwrite firstMeasuredAt and emits NO second event.
    let later = precise_now + ChronoDuration::seconds(30);
    evaluator
        .evaluate_incoming_request(&real_request, None, later)
        .await?;

    let first_second: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "firstMeasuredAt" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(first_second, first_after);
    assert_eq!(emitter.events.lock().len(), 1);

    Ok(())
}

/// Open pages hear once that a monitor changed when a missing heartbeat takes it down and when
/// a check brings it back, and hear nothing of a check that leaves its status (#17123).
#[tokio::test]
async fn a_status_a_check_changes_is_told_to_open_pages_once() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let pages = Arc::new(RecordingRealtimeEmitter::default());
    let records = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            realtime_emitter: Some(pages.clone()),
            ..PgServiceConfig::default()
        },
    );
    let (store, state) =
        domain_state_on(PgCoreStore::new(pool.clone()).with_records(Arc::new(records)));
    let evaluator = make_evaluator(&pool, &state);
    let steps = heartbeat_steps(5);
    let monitor =
        seed_monitor(&pool, project, INCOMING_REQUEST, &steps, UP_STATUS_ID, true).await?;
    let now = Utc::now();
    sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(now - ChronoDuration::hours(1))
        .execute(&pool)
        .await?;
    let status = async || {
        let stored = store.get_monitor(&monitor.to_string()).await?;
        Ok::<_, Box<dyn Error>>(stored.ok_or("no monitor")?.current_monitor_status_id)
    };
    let heard = || std::mem::take(&mut *pages.events.lock());
    let update = RealtimeEvent {
        table_name: "Monitor".to_string(),
        event_type: "update".to_string(),
        record_id: monitor.to_string(),
        tenant_id: Some(project.to_string()),
    };

    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    sweep.sweep(&test_worker_ctx(), now).await?;
    assert_eq!(status().await?, DOWN_STATUS_ID);
    assert_eq!(heard(), std::slice::from_ref(&update));

    let request = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(monitor),
        "incomingRequestReceivedAt": iso_time(now),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": false,
        "requestMethod": "POST",
        "requestHeaders": {},
        "requestBody": { "ok": true }
    });
    evaluator
        .evaluate_incoming_request(&request, None, now)
        .await?;
    assert_eq!(status().await?, UP_STATUS_ID);
    assert_eq!(heard(), [update]);

    let later = now + ChronoDuration::seconds(30);
    evaluator
        .evaluate_incoming_request(&request, None, later)
        .await?;
    assert_eq!(heard(), []);
    Ok(())
}

// ============================================================================
// #14209: SecretGate Shared Valkey Policy/Labels Cache & Per-Process Signing Values
// ============================================================================

#[tokio::test]
async fn issue_14209_secret_gate_shares_valkey_policy_labels_and_caches_signing_values(
) -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (enc_secret, secrets) = test_secrets();
    let project = seed_project(&pool).await?;
    let steps = heartbeat_steps(5);
    let monitor_id =
        seed_monitor(&pool, project, INCOMING_REQUEST, &steps, UP_STATUS_ID, true).await?;

    // Require incoming request secret, create a label, attach it to monitor + secret.
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;

    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2, 'Prod Webhooks', $3, '#000000')"#,
    )
    .bind(label_id)
    .bind(project)
    .bind(format!("prod-webhooks-{label_id}"))
    .execute(&pool)
    .await?;

    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(monitor_id)
        .bind(label_id)
        .execute(&pool)
        .await?;

    let raw_secret = format!("turn2-webhook-secret-{}", Uuid::new_v4());
    let secret_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2, 'Label Secret', $3, 'Monitors With Labels')"#,
    )
    .bind(secret_id)
    .bind(project)
    .bind(encrypt(&raw_secret, &enc_secret))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecretLabel" ("incomingRequestSecretId", "labelId")
           VALUES ($1, $2)"#,
    )
    .bind(secret_id)
    .bind(label_id)
    .execute(&pool)
    .await?;

    // Connect to real Valkey when OU_TEST_VALKEY_URL is set, otherwise LocalCacheBackend.
    let cache: Arc<dyn CacheBackend> = match std::env::var("OU_TEST_VALKEY_URL") {
        Ok(url) if !url.trim().is_empty() => {
            Arc::new(ValkeyCacheBackend::connect(url.trim()).await?)
        }
        _ => Arc::new(LocalCacheBackend::new(1024)),
    };

    let policy_key = kept_policy_key(project);
    let labels_key = kept_labels_key(monitor_id);

    // Ensure clean keys before running.
    let _ = cache.delete(&policy_key).await;
    let _ = cache.delete(&labels_key).await;

    let gate = SecretGate::new(pool.clone(), secrets.clone(), None).with_cache(Arc::clone(&cache));
    let edge = EdgeKeys::new(
        pool.clone(),
        secrets.clone(),
        Some(Arc::clone(&cache)),
        None,
    );

    // 1. Worker decision populates both shared Valkey keys (`incoming-request-secret-policy-v3-<project>`
    //    and `incoming-request-monitor-labels-<monitor>`).
    let decision = gate
        .decide_in_worker(
            project,
            monitor_id,
            &[hash_secret(&raw_secret)],
            &json!({}),
            None,
            Utc::now(),
        )
        .await?;
    assert_eq!(decision.verdict, SecretVerdict::Accepted);
    assert!(!decision.is_refused);

    assert!(
        cache.get(&policy_key).await?.is_some(),
        "expected policy cached in Valkey under {policy_key}"
    );
    assert!(
        cache.get(&labels_key).await?.is_some(),
        "expected labels cached in Valkey under {labels_key}"
    );

    // Also warm per-process signing_secrets cache.
    let cached_policy = gate.get_policy(project).await?;
    let signing = gate.signing_secrets(project, &cached_policy).await?;
    assert_eq!(signing.len(), 1);
    assert_eq!(signing[0].value, raw_secret);

    // 2. Mutate Postgres directly without invalidating Valkey: both SecretGate and EdgeKeys
    //    MUST serve the shared cached policy, labels, and per-process signing values!
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = false WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    sqlx::query(r#"DELETE FROM "MonitorLabel" WHERE "monitorId" = $1"#)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    let edge_policy = edge.policy(project).await?;
    assert!(
        edge_policy.is_required,
        "EdgeKeys must share SecretGate's cached policy key"
    );
    let cached_labels = gate.get_monitor_label_ids(monitor_id).await?;
    assert_eq!(cached_labels, vec![label_id.to_string()]);

    let signing_cached = gate.signing_secrets(project, &cached_policy).await?;
    assert_eq!(signing_cached.len(), 1);
    assert_eq!(signing_cached[0].value, raw_secret);

    // 3. Once the cache keeps neither, fresh reads observe the updated Postgres state.
    cache.delete(&policy_key).await?;
    cache.delete(&labels_key).await?;

    let reloaded_policy = gate.get_policy(project).await?;
    assert!(!reloaded_policy.is_required);
    let reloaded_labels = gate.get_monitor_label_ids(monitor_id).await?;
    assert!(reloaded_labels.is_empty());

    // Clean up all Valkey keys touched by this test.
    let _ = cache.delete(&policy_key).await;
    let _ = cache.delete(&labels_key).await;

    Ok(())
}

// ============================================================================
// #14208: ReceivingCoverage, ReceivingSilence, Ledgers, Backlog & Sweeps
// ============================================================================

#[tokio::test]
async fn issue_14208_receiving_coverage_ledgers_backlog_and_sweeps() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let (store, state) = domain_state(&pool);
    let evaluator = make_evaluator(&pool, &state);
    let coverage = ReceivingCoverage::new(pool.clone()).without_cache();

    // Base clock `now`: clean minute boundary so receiving-minute math is exact.
    let now = to_millisecond(Utc::now());

    // ------------------------------------------------------------------------
    // Part A: InstanceReceivingPeriod outage + reconnect grace
    // Receiving [now-30m, now-20m], outage [now-20m, now-8m] (12m),
    // reconnect grace [now-8m, now-6m] (2m), receiving [now-8m, now].
    // Total non-receiving in [now-20m, now] = 14m; receiving = 6m!
    // ------------------------------------------------------------------------
    assert!(record_receiving_heartbeat_at(&pool, now - ChronoDuration::minutes(30)).await?);
    // Extending within 90s stays in same period (returns false).
    assert!(!record_receiving_heartbeat_at(&pool, now - ChronoDuration::minutes(29)).await?);
    sqlx::query(
        r#"UPDATE "InstanceReceivingPeriod" SET "lastReceivingAt" = $1 WHERE "deletedAt" IS NULL"#,
    )
    .bind(now - ChronoDuration::minutes(20))
    .execute(&pool)
    .await?;
    // After 12-minute outage, new receiving period starts at now-8m and extends to now.
    assert!(record_receiving_heartbeat_at(&pool, now - ChronoDuration::minutes(8)).await?);
    sqlx::query(
        r#"UPDATE "InstanceReceivingPeriod"
           SET "lastReceivingAt" = $1
           WHERE "startedAt" = $2"#,
    )
    .bind(now)
    .bind(now - ChronoDuration::minutes(8))
    .execute(&pool)
    .await?;

    let gaps = coverage
        .get_gaps(now - ChronoDuration::minutes(30), now, now)
        .await?;
    assert_eq!(gaps.len(), 2);
    assert_eq!(gaps[0].reason, ReceivingGapReason::NotReceiving);
    assert_eq!(gaps[1].reason, ReceivingGapReason::Reconnecting);

    // Incoming Request monitor with 10-minute silence threshold, last heard 18 minutes ago:
    // wall = 18m (> 10m), but receiving = 6m (<= 10m) because 12m fell in outage + reconnect grace!
    let steps = heartbeat_steps(10);
    let hb_monitor =
        seed_monitor(&pool, project, INCOMING_REQUEST, &steps, UP_STATUS_ID, true).await?;
    let last_received = now - ChronoDuration::minutes(18);
    let as_received = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(hb_monitor),
        "incomingRequestReceivedAt": iso_time(last_received),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": true
    });
    sqlx::query(r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#)
        .bind(hb_monitor)
        .bind(&as_received)
        .execute(&pool)
        .await?;

    // Direct filter check: Not Recieved In Minutes (10) does NOT fire; Recieved In Minutes (10) DOES
    // and cites the non-receiving minutes in its explanation.
    let not_received_filter = json!({
        "checkOn": "Incoming Request",
        "filterType": "Not Recieved In Minutes",
        "value": 10
    });
    let received_filter = json!({
        "checkOn": "Incoming Request",
        "filterType": "Recieved In Minutes",
        "value": 10
    });
    assert_eq!(
        judged_by(&not_received_filter, &as_received, now, &coverage).await?,
        None
    );
    let matched_text = judged_by(&received_filter, &as_received, now, &coverage)
        .await?
        .ok_or("expected Recieved In Minutes match during outage")?;
    assert!(
        matched_text.contains("while OneUptime was not receiving requests, which do not count."),
        "unexpected wording: {matched_text}"
    );

    // CheckHeartbeat sweep skips hb_monitor via isWithinReceivingOutageGrace!
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(LocalCacheBackend::new(1024)),
    );
    let outcome = sweep.sweep(&test_worker_ctx(), now).await?;
    assert!(!outcome.skipped);
    assert_eq!(
        outcome.judged, 0,
        "CheckHeartbeat must skip monitors inside ReceivingCoverage outage grace"
    );
    let hb_status = store
        .get_monitor(&hb_monitor.to_string())
        .await?
        .ok_or("monitor")?
        .current_monitor_status_id;
    assert_eq!(hb_status, UP_STATUS_ID);

    // ------------------------------------------------------------------------
    // Part B: InstanceIngestLossPeriod treated as NotReceiving
    // ------------------------------------------------------------------------
    sqlx::query(r#"DELETE FROM "InstanceReceivingPeriod""#)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "InstanceIngestLossPeriod"
             ("startedAt", "lastLostAt", "lostBatches", "reasons", "version")
           VALUES ($1, $2, 42, '{"clickhouse_refused": 42}'::jsonb, 1)"#,
    )
    .bind(now - ChronoDuration::minutes(14))
    .bind(now - ChronoDuration::minutes(4))
    .execute(&pool)
    .await?;

    let since = now - ChronoDuration::minutes(12);
    let loss_gaps = coverage.get_gaps(since, now, now).await?;
    assert_eq!(
        get_receiving_ms(&loss_gaps, since, now) / 60_000,
        4,
        "12m wall minus 8m overlapping ingest-loss stretch = 4m receiving"
    );

    // Monitor with 5m threshold silent for 12 wall minutes (4 receiving minutes) stays UP.
    let loss_check = json!({
        "projectId": object_id_json(project),
        "monitorId": object_id_json(hb_monitor),
        "incomingRequestReceivedAt": iso_time(now - ChronoDuration::minutes(12)),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingRequestReceivedAt": true
    });
    let loss_filter = json!({
        "checkOn": "Incoming Request",
        "filterType": "Not Recieved In Minutes",
        "value": 5
    });
    assert_eq!(
        judged_by(&loss_filter, &loss_check, now, &coverage).await?,
        None
    );

    // ------------------------------------------------------------------------
    // Part C: Live ou_jobs MonitorIngest backlog (`CatchingUp`) shifts
    // CheckServerOnlineStatusExecutor stale_cutoff backwards.
    // ------------------------------------------------------------------------
    sqlx::query(r#"DELETE FROM "InstanceIngestLossPeriod""#)
        .execute(&pool)
        .await?;
    let job_queue = PgJobQueue::new(pool.clone());
    job_queue.ensure_schema().await?;
    let backlog_since = now - ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "ou_jobs" ("queue", "payload", "status", "created_at", "updated_at")
           VALUES ('MonitorIngest', '{}'::jsonb, 'queued', $1, $1)"#,
    )
    .bind(backlog_since)
    .execute(&pool)
    .await?;

    let oldest = oldest_waiting_ingest_job(&pool, now, now).await?;
    assert_eq!(oldest.map(to_millisecond), Some(backlog_since));

    let backlog_gaps = coverage
        .get_gaps(now - ChronoDuration::minutes(15), now, now)
        .await?;
    assert_eq!(backlog_gaps.len(), 1);
    assert_eq!(backlog_gaps[0].reason, ReceivingGapReason::CatchingUp);

    // Server monitor last heard from 5 minutes ago (> 3m wall cutoff) is NOT flipped Offline
    // because the 10-minute MonitorIngest backlog shifts stale_cutoff to now - 13m!
    let server_mon = seed_monitor(
        &pool,
        project,
        monitor_type::SERVER,
        &server_online_steps(),
        UP_STATUS_ID,
        true,
    )
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "serverMonitorRequestReceivedAt" = $2 WHERE "_id" = $1"#)
        .bind(server_mon)
        .bind(now - ChronoDuration::minutes(5))
        .execute(&pool)
        .await?;

    let server_sweep = CheckServerOnlineStatusExecutor::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(LocalCacheBackend::new(1024)),
        Arc::new(LocalCacheBackend::new(1024)),
    )
    .with_heartbeat_state(MonitorHeartbeatState::with_cache(Arc::new(
        LocalCacheBackend::new(1024),
    )));
    let evaluated_servers = look_for_silent_servers(&server_sweep, JobDeadline::none()).await?;
    assert_eq!(
        evaluated_servers.records_processed, 0,
        "backlog-adjusted stale_cutoff must protect server monitors heard from during CatchingUp"
    );
    let server_status = store
        .get_monitor(&server_mon.to_string())
        .await?
        .ok_or("server monitor")?
        .current_monitor_status_id;
    assert_eq!(server_status, UP_STATUS_ID);

    Ok(())
}
