//! What is sent to OneUptime is judged by the monitors that watch it: sent as a client sends it,
//! kept as this crate keeps it, and judged as the workers judge it, on live PostgreSQL and
//! ClickHouse.

use crate::otlp_service::Pipeline;
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::RawQuery;
use axum::http::{Method, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::IngestBuffer as _;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_ingest::auth::{
    MemoryIngestBuffer, PgJobEnqueuer, TelemetryKeyPolicy, TelemetryState, INGEST_JOB_QUEUES,
};
use ou_ingest::compatible;
use ou_ingest::monitor_ingest::{self, MonitorIngestState, PgMonitorKeys};
use ou_ingest::otlp_bridge::synthetic_project_authorized;
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_ingest::probe_work::{DevicePollCapabilities, PgProbeWorkStore};
use ou_ingest::secondary;
use ou_jobs::PgJobQueue;
use ou_monitor::edge::EdgeKeys;
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::incoming_jobs::{
    queue_jobs_of_left_waiting, CheckHeartbeat, IncomingRequestJob, IncomingRequestPendingJob,
    PgMonitorIngestQueueSink, CHECK_HEARTBEAT,
};
use ou_monitor::incoming_request_stores::{IncomingRequestPendingStore, PendingRequestLimits};
use ou_monitor::incoming_secrets::SecretGate;
use ou_monitor::ingest_jobs::{IngestError, IngestJob, ProbeCheckJob};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::monitor_log::{MonitorLogRecord, MonitorLogWriter};
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::records::MonitorRecords;
use ou_monitor::snmp_trap_queue::{WaitingSnmpTraps, SNMP_TRAP_LISTS_QUEUE};
use ou_monitor::telemetry_monitor::{
    CheckServerOnlineStatusExecutor, IncomingEmailIngestJob, ServerMonitorIngestJob,
    TelemetryMonitorEvaluator, SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB,
};
use ou_probe::config::ProbeConfig;
use ou_probe::monitors::MonitorExecutor;
use ou_security::ClientIpResolver;
use ou_telemetry::otlp_codec::decode_logs_json;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Gives a new incident or alert the state its project's start in, as the server's hooks do.
#[derive(Debug)]
struct StartingState {
    column: &'static str,
    state: Uuid,
}

#[async_trait]
impl ModelHooks for StartingState {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by
            .data
            .insert(self.column.to_string(), json!(self.state));
        Ok(OnCreate::new(create_by))
    }
}

/// Keeps a monitor's status in its row.
#[derive(Debug)]
struct Statuses {
    pool: PgPool,
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId"::text FROM "Monitor" WHERE "_id" = $1::uuid"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .flatten())
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.current_status(monitor_id).await
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        sqlx::query(
            r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $2::uuid WHERE "_id" = $1::uuid"#,
        )
        .bind(change.monitor_id)
        .bind(change.monitor_status_id)
        .execute(&self.pool)
        .await?;
        Ok(StatusWrite::Written)
    }
}

/// Keeps what each check of a monitor writes to its Monitoring Logs.
#[derive(Debug, Default)]
struct MonitoringLogs {
    rows: Mutex<Vec<Value>>,
}

#[async_trait]
impl MonitorLogWriter for MonitoringLogs {
    async fn write_log(&self, record: &MonitorLogRecord) -> Result<(), String> {
        self.rows.lock().push(record.to_clickhouse_row());
        Ok(())
    }
}

/// A project whose monitors open incidents and alerts, and what judges them.
struct Project {
    pool: PgPool,
    id: Uuid,
    operational: Uuid,
    offline: Uuid,
    severity: Uuid,
    alert_severity: Uuid,
    evaluator: PgMonitorEvaluator,
    /// The incoming requests kept for their monitors.
    waiting: IncomingRequestPendingStore,
}

impl Project {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let [id, operational, offline, severity, alert_severity] = [(); 5].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Shop', 'shop-' || $1::text)"#,
        )
        .bind(id)
        .execute(&pool)
        .await?;
        for (status, name, priority) in
            [(operational, "Operational", 1_i16), (offline, "Offline", 2)]
        {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug",
                       "color", "priority", "isOperationalState", "isOfflineState")
                   VALUES ($1, 1, $2, $3, $3 || $1::text, '#22c55e', $4, $4 = 1, $4 = 2)"#,
            )
            .bind(status)
            .bind(id)
            .bind(name)
            .bind(priority)
            .execute(&pool)
            .await?;
        }
        let mut hooks = PgHookRegistry::new();
        for (kind, severity, column, slug) in [
            (
                "Incident",
                severity,
                "currentIncidentStateId",
                r#", "slug""#,
            ),
            ("Alert", alert_severity, "currentAlertStateId", ""),
        ] {
            let sql = format!(
                r#"INSERT INTO "{kind}Severity" ("_id", "version", "projectId", "name", "slug",
                       "color", "order")
                   VALUES ($1, 1, $2, 'Critical', 'critical-' || $1::text, '#dc2626', 1)"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(severity)
                .bind(id)
                .execute(&pool)
                .await?;
            for (name, order) in [("Resolved", 2_i16), ("Created", 1)] {
                // An alert's state has no slug.
                let sql = format!(
                    r#"INSERT INTO "{kind}State" ("_id", "version", "projectId", "name", "color",
                           "order", "isCreatedState", "isAcknowledgedState", "isResolvedState"{slug})
                       VALUES ($1, 1, $2, $3, '#ef4444', $4, $4 = 1, FALSE, $4 = 2{})"#,
                    if slug.is_empty() {
                        ""
                    } else {
                        ", $3 || $1::text"
                    },
                );
                let state = Uuid::new_v4();
                sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(state)
                    .bind(id)
                    .bind(name)
                    .bind(order)
                    .execute(&pool)
                    .await?;
                if name == "Created" {
                    hooks.register(kind, Arc::new(StartingState { column, state }))?;
                }
            }
        }
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let evaluator = PgMonitorEvaluator::new(
            pool.clone(),
            Arc::new(Statuses { pool: pool.clone() }),
            MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new()),
            Arc::new(LocalCacheBackend::new(100)),
        );
        let waiting =
            IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
        Ok(Self {
            pool,
            id,
            operational,
            offline,
            severity,
            alert_severity,
            evaluator,
            waiting,
        })
    }

    /// A monitor that goes offline and opens an incident when `filters` are met, its step
    /// configured with `step`.
    async fn monitor(&self, kind: &str, step: Value, filters: Value) -> TestResult<Uuid> {
        self.monitor_titled(kind, step, filters, "Down").await
    }

    /// [`Self::monitor`], whose incidents get their title from the template `title`.
    async fn monitor_titled(
        &self,
        kind: &str,
        step: Value,
        filters: Value,
        title: &str,
    ) -> TestResult<Uuid> {
        let criteria = json!({
            "id": Uuid::new_v4(),
            "name": "Down",
            "filterCondition": "All",
            "filters": filters,
            "changeMonitorStatus": true,
            "monitorStatusId": self.offline,
            "createIncidents": true,
            "incidents": [{
                "id": "incident",
                "title": title,
                "description": "",
                "incidentSeverityId": self.severity,
                "autoResolveIncident": true,
            }],
        });
        self.monitor_judged_by(kind, step, criteria).await
    }

    /// A monitor whose step, configured with `step`, has the one `criteria`.
    async fn monitor_judged_by(
        &self,
        kind: &str,
        step: Value,
        criteria: Value,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let mut step = step;
        step["id"] = json!("step");
        step["monitorCriteria"] = json!({
            "_type": "MonitorCriteria",
            "value": { "monitorCriteriaInstanceArray": [{
                "_type": "MonitorCriteriaInstance",
                "value": criteria,
            }] },
        });
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                   "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES ($1, 1, $2, $3, $3 || $1::text, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(self.id)
        .bind(kind)
        .bind(self.operational)
        .bind(json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": self.operational,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": step }],
            },
        }))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Gives the monitor a key, kept in `column` as it is.
    async fn give_key(&self, monitor: Uuid, column: &str) -> TestResult<Uuid> {
        let key = Uuid::new_v4();
        let sql = format!(r#"UPDATE "Monitor" SET "{column}" = $2 WHERE "_id" = $1"#);
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(monitor)
            .bind(key.to_string())
            .execute(&self.pool)
            .await?;
        Ok(key)
    }

    /// A probe of the server's own, which takes the checks of every project, its key `probe-key`.
    async fn probe(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, 'probe-key', 'Probe', 'probe-' || $1::text, '1.0.0', TRUE)"#,
        )
        .bind(id)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Has the monitor checked by the probe.
    async fn assign(&self, monitor: Uuid, probe: Uuid) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "isEnabled")
               VALUES (1, $1, $2, $3, TRUE)"#,
        )
        .bind(self.id)
        .bind(probe)
        .bind(monitor)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The routes probes and agents report to, queueing on the project's database. An incoming
    /// request is kept with the others of its monitor, or queued on its own (`is_kept`).
    async fn report_routes(&self, probe: Uuid, is_kept: bool) -> TestResult<Router> {
        PgJobQueue::new(self.pool.clone()).ensure_schema().await?;
        let queue = Arc::new(PgJobEnqueuer::new(self.pool.clone()));
        let probes = ProbeIngestState::new(queue.clone(), Arc::new(MemoryIngestBuffer::new()));
        probes.set_inbound_email(
            Some(EMAIL_DOMAIN.to_string()),
            Some(EMAIL_WEBHOOK_SECRET.to_string()),
        );
        probes.register_probe(ProbeRecord {
            id: probe.to_string(),
            key: "probe-key".to_string(),
            project_id: None,
            name: "Probe".to_string(),
            description: None,
            is_global_probe: true,
            last_alive: None,
        });
        let edge = EdgeKeys::new(self.pool.clone(), key_secrets(), None, None);
        let limits = PendingRequestLimits::default();
        let monitors = MonitorIngestState::with_lookup(Arc::new(PgMonitorKeys::new(edge)), queue)
            .with_pending_store(self.waiting.clone(), is_kept, limits);
        Ok(Router::new()
            .nest("/probe-ingest", probe_ingest::router(probes))
            .nest("/monitors", monitor_ingest::router(monitors)))
    }

    /// Judges every report that waits on the project's database, as the workers do, and says how
    /// many those were.
    async fn judge_reports(&self) -> TestResult<usize> {
        let keys = MonitorKeys::new(self.pool.clone(), key_secrets());
        let gate = SecretGate::new(self.pool.clone(), key_secrets(), None);
        let requests = IncomingRequestJob::new(self.evaluator.clone(), keys.clone(), gate);
        let kept = IncomingRequestPendingJob::new(
            self.pool.clone(),
            requests.clone(),
            self.waiting.clone(),
            Arc::new(PgMonitorIngestQueueSink::new(self.pool.clone())),
        );
        let named: [Arc<dyn IngestJob>; 5] = [
            Arc::new(ProbeCheckJob::new(self.evaluator.clone())),
            Arc::new(ServerMonitorIngestJob::new(
                self.evaluator.clone(),
                keys.clone(),
            )),
            Arc::new(
                IncomingEmailIngestJob::new(self.evaluator.clone(), keys)
                    .with_inbound_domain(Some(EMAIL_DOMAIN.to_string())),
            ),
            Arc::new(requests),
            Arc::new(kept),
        ];
        let queue = PgJobQueue::new(self.pool.clone());
        let mut judged = 0;
        for name in INGEST_JOB_QUEUES {
            while let Some(job) = queue
                .claim_next(name, "worker", Duration::from_secs(30))
                .await?
            {
                let report = &job.payload;
                let probe = || Uuid::parse_str(report["probeId"].as_str().unwrap_or_default());
                match name {
                    SNMP_TRAP_LISTS_QUEUE => {
                        let traps =
                            WaitingSnmpTraps::new(self.pool.clone(), None, self.evaluator.clone());
                        traps
                            .run(WorkerJobContext::new(
                                name,
                                QueueName::MonitorIngest,
                                report.clone(),
                                JobDeadline::none(),
                            ))
                            .await?;
                    }
                    "probe-network-device-poll" => {
                        process_network_device_poll(
                            &self.pool,
                            None,
                            &self.evaluator,
                            probe()?,
                            report["payload"].clone(),
                            Utc::now(),
                        )
                        .await?;
                    }
                    _ => {
                        let handler = named
                            .iter()
                            .find(|handler| report["jobName"] == handler.job_name())
                            .ok_or("a report no worker of the test's takes")?;
                        match handler.apply(&report["data"]).await {
                            // As the workers do with a report of nothing they know.
                            Ok(_) | Err(IngestError::Dropped(_)) => {}
                            Err(error) => return Err(error.into()),
                        }
                    }
                }
                assert!(queue.ack(job.id, "worker").await?);
                judged += 1;
            }
        }
        Ok(judged)
    }

    /// How many incidents the project has.
    async fn incidents(&self) -> TestResult<i64> {
        self.rows("Incident").await
    }

    /// How many rows of `table` the project has.
    async fn rows(&self, table: &str) -> TestResult<i64> {
        let sql = format!(r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1"#);
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// How many of its monitors are offline.
    async fn offline_monitors(&self) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Monitor" WHERE "currentMonitorStatusId" = $1"#,
        )
        .bind(self.offline)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The titles of its incidents, in the order they were opened.
    async fn titles(&self) -> TestResult<Vec<String>> {
        Ok(sqlx::query_scalar(
            r#"SELECT "title" FROM "Incident" WHERE "projectId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.id)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// The domain the monitors' addresses are on, and the secret the email webhook's address ends with.
const EMAIL_DOMAIN: &str = "in.example.com";
const EMAIL_WEBHOOK_SECRET: &str = "email-webhook-of-the-test";

/// The secret the monitors' keys would be encrypted with: the tests' are stored as they are.
fn key_secrets() -> KeySecrets {
    KeySecrets::new("monitor-key-secret", None)
}

async fn answered(app: &Router, request: Request<Body>) -> TestResult<StatusCode> {
    Ok(app.clone().oneshot(request).await?.status())
}

/// The status and the JSON a body of JSON is answered with.
async fn posted(app: &Router, uri: &str, body: String) -> TestResult<(StatusCode, Value)> {
    posted_as(app, uri, "application/json", body).await
}

/// The status and the JSON a body of the type `content_type` is answered with.
async fn posted_as(
    app: &Router,
    uri: &str,
    content_type: &str,
    body: String,
) -> TestResult<(StatusCode, Value)> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", content_type)
        .body(Body::from(body))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body)?))
}

/// A log monitor on the level Error opens its incident for an error line Promtail sent, whose
/// level stands in the line alone (#16923).
#[tokio::test]
async fn a_log_monitor_on_errors_opens_an_incident_for_a_line_pushed_the_loki_way() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    let project = Project::new(pool.clone()).await?;
    let monitor = project
        .monitor(
            "Logs",
            json!({ "logMonitor": { "severityTexts": ["Error"], "lastXSecondsOfLogs": 300 } }),
            json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]),
        )
        .await?;
    let evaluator =
        TelemetryMonitorEvaluator::new(pool, clickhouse.clone(), project.evaluator.clone());

    let (state, store, stored, _, _) = TelemetryState::in_memory();
    store.upsert_key(TelemetryKeyPolicy::server(
        "key",
        project.id.to_string(),
        "loki-key",
    ));
    let app = compatible::router(state);
    for (line, incidents) in [
        (r#"level=info msg="paid""#, 0),
        (r#"ts=1 level=error msg="payment failed""#, 1),
    ] {
        let sent = Utc::now();
        let nanoseconds = sent.timestamp_nanos_opt().unwrap_or_default().to_string();
        let push = json!({ "streams": [{
            "stream": { "job": "checkout" },
            "values": [[nanoseconds, line]],
        }] });
        let request = Request::builder()
            .method(Method::POST)
            .uri("/loki/api/v1/push")
            .header("authorization", "Bearer loki-key")
            .header("content-type", "application/json")
            .body(Body::from(push.to_string()))?;
        assert_eq!(answered(&app, request).await?, StatusCode::NO_CONTENT);
        let row = stored
            .rows_for_table("LogItemV3")
            .pop()
            .ok_or("the log is stored")?;
        clickhouse
            .insert_json_each_row_bytes("LogItemV3", row.to_string().as_bytes())
            .await?;
        evaluator
            .evaluate_monitor(monitor, sent + ChronoDuration::seconds(1))
            .await?;
        assert_eq!(project.incidents().await?, incidents, "{line}");
    }
    Ok(())
}

/// A log monitor counts a syslog message in the check after it arrived, whatever the clock of its
/// device is set to: the message names no time zone (#18804).
#[tokio::test]
async fn a_log_monitor_counts_the_syslog_of_a_device_that_is_not_on_utc() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    for hours in [9, -8] {
        let project = Project::new(pool.clone()).await?;
        let monitor = project
            .monitor(
                "Logs",
                json!({ "logMonitor": { "severityTexts": ["Error"], "lastXSecondsOfLogs": 60 } }),
                json!([{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }]),
            )
            .await?;
        let evaluator = TelemetryMonitorEvaluator::new(
            pool.clone(),
            clickhouse.clone(),
            project.evaluator.clone(),
        );
        let (state, store, stored, _, _) = TelemetryState::in_memory();
        store.upsert_key(TelemetryKeyPolicy::server(
            "key",
            project.id.to_string(),
            "syslog-key",
        ));

        let written = Utc::now() + ChronoDuration::hours(hours);
        let line = format!(
            "<131>{} fw-1 app: the link is down",
            written.format("%b %e %H:%M:%S")
        );
        let request = Request::builder()
            .method(Method::POST)
            .uri("/syslog/v1/logs")
            .header("x-oneuptime-token", "syslog-key")
            .header("content-type", "application/json")
            .body(Body::from(json!({ "messages": [line] }).to_string()))?;
        let app = secondary::router(state);
        assert_eq!(answered(&app, request).await?, StatusCode::OK);
        let row = stored
            .rows_for_table("LogItemV3")
            .pop()
            .ok_or("the log is stored")?;
        let device_time = written.format("%Y-%m-%dT%H:%M:%S.000Z").to_string();
        assert_eq!(row["attributes"]["syslog.deviceTime"], device_time);
        clickhouse
            .insert_json_each_row_bytes("LogItemV3", row.to_string().as_bytes())
            .await?;
        evaluator
            .evaluate_monitor(monitor, Utc::now() + ChronoDuration::seconds(1))
            .await?;
        assert_eq!(project.incidents().await?, 1, "{hours} hours from UTC");
    }
    Ok(())
}

/// The guide that has people alert on a failed replication (#14357).
const DIRECTORY_GUIDE: &str = include_str!(
    "../../../../../packages/App/FeatureSet/Docs/Content/en/telemetry/active-directory.md"
);

/// The titles of the project's alerts `ids`, in order.
async fn alert_titles(project: &Project, ids: &[Uuid]) -> TestResult<Vec<String>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "_id" = ANY($1) ORDER BY "title""#)
            .bind(ids)
            .fetch_all(&project.pool)
            .await?,
    )
}

/// The monitor that the Active Directory guide has people make opens an alert for each domain
/// controller that logs one of the guide's events, sent as OneUptime's default config for Windows
/// sends them, and for nothing else its logs say. An alert resolves a day after the last of them.
#[tokio::test]
async fn a_domain_controller_that_cannot_replicate_has_an_alert_of_its_own() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    let project = Project::new(pool.clone()).await?;
    let events: Vec<&str> = DIRECTORY_GUIDE
        .lines()
        .find(|line| line.starts_with("1311 OR "))
        .ok_or("the guide names the events")?
        .split(" OR ")
        .collect();
    let title = "Active Directory replication fails on {{resource.host.name}}";
    assert!(DIRECTORY_GUIDE.contains(title));
    assert!(DIRECTORY_GUIDE
        .contains("`winlog.channel` the same way, with `Directory Service OR DFS Replication`"));
    let step = json!({ "logMonitor": {
        "attributes": {
            "winlog.event_id": { "_type": "Wildcard", "value": events },
            "winlog.channel": {
                "_type": "Wildcard",
                "value": ["Directory Service", "DFS Replication"],
            },
        },
        "groupByAttributes": ["resource.host.name"],
        "lastXSecondsOfLogs": 86_400,
    } });
    let criteria = json!({
        "id": Uuid::new_v4(),
        "name": "A matching log arrived",
        "filterCondition": "All",
        "filters": [{ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 }],
        "createAlerts": true,
        "alerts": [{
            "id": "alert",
            "title": title,
            "description": "",
            "alertSeverityId": project.alert_severity,
            "autoResolveAlert": true,
        }],
    });
    let monitor = project.monitor_judged_by("Logs", step, criteria).await?;

    // A controller for each event, and what must stay quiet: a warning that says nothing of a copy,
    // numbers that only hold one of the events, the DNS server's own event of one of the numbers,
    // and a line that has the number in its text alone.
    let sent = Utc::now();
    let mut lines: Vec<(String, &str, Option<&str>)> = events
        .iter()
        .map(|event| {
            let log = match *event {
                "2213" | "4012" => "DFS Replication",
                _ => "Directory Service",
            };
            (format!("dc-{event}"), log, Some(*event))
        })
        .collect();
    for event in ["2886", "13110", "41864"] {
        lines.push((format!("quiet-{event}"), "Directory Service", Some(event)));
    }
    lines.push(("dns01".to_string(), "DNS Server", Some("4012")));
    lines.push(("web01".to_string(), "Directory Service", None));
    let logs: Vec<Value> = lines
        .iter()
        .map(|(host, log, event)| {
            let text =
                |key: &str, value: &str| json!({ "key": key, "value": { "stringValue": value } });
            let mut attributes = vec![text("winlog.channel", log)];
            attributes.extend(event.map(|event| text("winlog.event_id", event)));
            json!({
                "resource": { "attributes": [text("host.name", host)] },
                "scopeLogs": [{ "logRecords": [{
                    "timeUnixNano": sent.timestamp_nanos_opt().unwrap_or_default().to_string(),
                    "severityNumber": 13,
                    "severityText": "Warning",
                    "body": { "stringValue": "Event 1311: the directory was not copied." },
                    "attributes": attributes,
                }] }],
            })
        })
        .collect();
    let pipeline = Pipeline::in_memory().map_err(|error| error.to_string())?;
    let key = synthetic_project_authorized(&project.id.to_string(), "k-otlp", None);
    let logs = decode_logs_json(json!({ "resourceLogs": logs }).to_string().as_bytes())?;
    pipeline
        .service
        .ingest_typed_logs(&key, &logs, None)
        .await?;
    let written = &pipeline.service.wal_writer;
    written.flush_all_to_wal().await?;
    for record in written.wal().read_pending().await? {
        if record.table == "LogItemV3" {
            clickhouse
                .insert_json_each_row_bytes(&record.table, &record.payload)
                .await?;
        }
    }

    let mut all: Vec<String> = events
        .iter()
        .map(|event| format!("Active Directory replication fails on dc-{event}"))
        .collect();
    all.sort();
    let none = Vec::new();
    let evaluator = TelemetryMonitorEvaluator::new(pool, clickhouse, project.evaluator.clone());
    for (after, opened, resolved) in [
        (ChronoDuration::seconds(1), &all, &none),
        (ChronoDuration::hours(23), &none, &none),
        (ChronoDuration::hours(25), &none, &all),
    ] {
        let evaluation = evaluator.evaluate_monitor(monitor, sent + after).await?;
        let titles = alert_titles(&project, &evaluation.alerts_opened).await?;
        assert_eq!(&titles, opened, "opened after {after}");
        let titles = alert_titles(&project, &evaluation.alerts_resolved).await?;
        assert_eq!(&titles, resolved, "resolved after {after}");
    }
    Ok(())
}

/// A null character, which PostgreSQL stores nowhere, keeps neither the report that holds it from
/// being judged nor the others of its batch, which may be another project's (#17019).
#[tokio::test]
async fn reports_are_judged_whatever_characters_they_hold() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;
    let from_the_probe = |mut report: Value| {
        report["probeId"] = json!(probe);
        report["probeKey"] = json!("probe-key");
        // What JavaScript writes of a text cut in an emoji, and of a number past any double.
        report
            .to_string()
            .replace("CUT", r"\ud83d")
            .replace(r#""PAST""#, "1e400")
    };
    let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let mut websites = Vec::new();
    for _ in 0..3 {
        let website = project
            .monitor("Website", json!({}), is_offline.clone())
            .await?;
        project.assign(website, probe).await?;
        websites.push(website);
    }
    let check = |website: usize, is_online: bool, body: &str| {
        json!({
            "monitorId": websites[website],
            "monitorStepId": "step",
            "isOnline": is_online,
            "responseTimeInMs": "PAST",
            "responseCode": if is_online { 200 } else { 0 },
            "responseBody": body,
            "failureCause": if is_online { "" } else { "connect ECONNREFUSED" },
        })
    };

    // A batch PostgreSQL cannot take leaves nothing behind, and is taken once it can.
    let batch = from_the_probe(json!({ "probeMonitorResponses": [
        check(0, true, "a file\0with zero bytes"),
        check(1, false, "CUT"),
        check(2, false, ""),
    ] }));
    let batches = "/probe-ingest/probe/response/ingest-batch";
    sqlx::raw_sql(
        r#"CREATE FUNCTION "no_room"() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
             IF NEW."payload"::text LIKE '%zero bytes%' THEN RETURN NEW; END IF;
             RAISE EXCEPTION 'no space left on device' USING ERRCODE = '53100';
           END $$;
           CREATE TRIGGER "no_room" BEFORE INSERT ON "ou_jobs"
           FOR EACH ROW EXECUTE FUNCTION "no_room"();"#,
    )
    .execute(&pool)
    .await?;
    let (status, _) = posted(&app, batches, batch.clone()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    sqlx::raw_sql(r#"DROP TRIGGER "no_room" ON "ou_jobs""#)
        .execute(&pool)
        .await?;
    assert_eq!(
        posted(&app, batches, batch).await?,
        (
            StatusCode::OK,
            json!({ "result": "processing", "accepted": 3 })
        )
    );
    assert_eq!(project.judge_reports().await?, 3, "each check once");
    assert_eq!(project.incidents().await?, 2);

    // A check of its own.
    let single = from_the_probe(json!({ "probeMonitorResponse": check(0, false, "zero\0") }));
    let (status, _) = posted(&app, "/probe-ingest/probe/response/ingest", single).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project.judge_reports().await?, 1);
    assert_eq!(project.incidents().await?, 3);

    // A server's agent.
    let server = project
        .monitor(
            "Server",
            json!({}),
            json!([{ "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 90 }]),
        )
        .await?;
    let key = project.give_key(server, "serverMonitorSecretKey").await?;
    let report = json!({ "serverMonitorResponse": {
        "hostname": "web-1",
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 99, "cores": 4 },
            "memoryMetrics": { "percentUsed": 10, "total": 8, "free": 7, "used": 1 },
            "diskMetrics": [],
        },
        "processes": [{ "pid": 7, "name": "java\0", "command": "java -jar app.jar" }],
    } });
    let agents = format!("/monitors/server-monitor/response/ingest/{key}");
    let (status, _) = posted(&app, &agents, report.to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project.judge_reports().await?, 1);
    assert_eq!(project.incidents().await?, 4);

    // A network device: what its poll reads, and the trap it sends.
    let device = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname",
               "probeId", "isPollingEnabled")
           VALUES ($1, 1, $2, 'Switch', 'switch-' || $1::text, '198.51.100.7', $3, TRUE)"#,
    )
    .bind(device)
    .bind(project.id)
    .bind(probe)
    .execute(&pool)
    .await?;
    for (check_on, options) in [
        ("SNMP Interface Is Down", json!({ "interfaceName": "*" })),
        ("SNMP Trap Received (Trap OID)", json!({})),
    ] {
        let filter = if check_on == "SNMP Interface Is Down" {
            json!({ "checkOn": check_on, "filterType": "True", "snmpMonitorOptions": options })
        } else {
            json!({ "checkOn": check_on, "filterType": "Equal To", "value": "1.3.6.1.4.1.999.1" })
        };
        let of_device = json!({ "networkDeviceMonitor": { "networkDeviceId": device } });
        project
            .monitor("Network Device", of_device, json!([filter]))
            .await?;
    }
    let poll = from_the_probe(json!({
        "networkDeviceId": device,
        "pingResponse": { "isReachable": true },
        "snmpResponse": {
            "isOnline": true,
            "systemInfo": { "sysDescr": "Switch OS\0", "sysName": "sw-1" },
            "interfaces": [{
                "index": 1,
                "name": "Gi1/0/1\0",
                "isAdministrativelyUp": true,
                "isOperationallyUp": false,
            }],
        },
    }));
    let polls = "/probe-ingest/probe/network-device/response/ingest";
    let (status, _) = posted(&app, polls, poll).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project.judge_reports().await?, 1);
    assert_eq!(project.incidents().await?, 5);
    let description: Option<String> =
        sqlx::query_scalar(r#"SELECT "sysDescr" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(device)
            .fetch_one(&pool)
            .await?;
    assert_eq!(description.as_deref(), Some("Switch OS\u{fffd}"));
    let trap = json!({
        "sourceIpAddress": "198.51.100.7",
        "version": "2c",
        "trapOid": "1.3.6.1.4.1.999.1",
        "varbinds": [{ "oid": "1.3.6.1.4.1.999.2", "value": "door open\0" }],
    });
    let traps = from_the_probe(json!({ "snmpTraps": [trap] }));
    assert_eq!(
        posted(&app, "/probe-ingest/probe/snmp-trap/batch", traps).await?,
        (
            StatusCode::OK,
            json!({ "result": "processing", "accepted": 1 })
        )
    );
    assert_eq!(project.judge_reports().await?, 1);
    assert_eq!(project.incidents().await?, 6);
    Ok(())
}

/// A probe that is handed a device every five minutes and never reports it hides nothing: after
/// three of its intervals the device's monitor says that its polls have stopped (#17612).
#[tokio::test]
async fn a_device_that_its_probe_takes_and_never_reports_is_offline() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;
    let device = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname",
               "probeId")
           VALUES ($1, 1, $2, 'Switch', $1::text, '198.51.100.7', $3)"#,
    )
    .bind(device)
    .bind(project.id)
    .bind(probe)
    .execute(&pool)
    .await?;
    let of_device = json!({ "networkDeviceMonitor": { "networkDeviceId": device } });
    let is_down = json!([{ "checkOn": "Device Is Reachable (ICMP)", "filterType": "False" }]);
    project
        .monitor("Network Device", of_device, is_down)
        .await?;

    // It answers once.
    let poll = json!({
        "probeId": probe, "probeKey": "probe-key", "networkDeviceId": device,
        "pollMode": "ping", "isOnline": true, "pingResponse": { "isOnline": true, "avgRttMs": 3 },
    });
    let polls = "/probe-ingest/probe/network-device/response/ingest";
    let (status, _) = posted(&app, polls, poll.to_string()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project.judge_reports().await?, 1);
    let polled_at = Utc::now();

    let work = PgProbeWorkStore::new(pool.clone(), key_secrets());
    let can = DevicePollCapabilities {
        pings_devices: true,
        reads_snmp_v3_contexts: true,
    };
    let coverage = ReceivingCoverage::new(pool.clone());
    for (minute, is_offline) in [(5, false), (10, false), (16, true)] {
        let now = polled_at + ChronoDuration::minutes(minute);
        let taken = work
            .claim_network_devices(&probe.to_string(), 100, can, now)
            .await?;
        assert_eq!(taken.devices.len(), 1, "minute {minute}");
        run_stale_poll_sweep(&pool, &project.evaluator, &coverage, None, now, 30).await?;
        let offline = project.offline_monitors().await?;
        assert_eq!(offline, i64::from(is_offline), "minute {minute}");
    }
    let cause: String = sqlx::query_scalar(r#"SELECT "rootCause" FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    let stopped = "No poll of this device has arrived for 16 minutes (the last one ran at ";
    assert!(cause.contains(stopped), "{cause}");
    Ok(())
}

/// The payment of a project fails, and its servers' agents go on reporting. None is refused, which it
/// would take for a wrong key and report less and less often, and nothing is judged. Once the
/// project has paid, nobody is paged for a server that is up, its next report counts at once, and
/// the one that went down in the meantime is found (#18192).
#[tokio::test]
async fn servers_are_judged_at_once_when_their_project_has_paid_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut project = Project::new(pool.clone()).await?;
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let cache = Arc::new(LocalCacheBackend::new(100));
    project.evaluator = project.evaluator.clone().with_cache(cache.clone());
    let app = monitor_ingest::router(MonitorIngestState::on_postgres(
        pool.clone(),
        key_secrets(),
        Some(cache.clone()),
        "signing-key-of-the-test",
        ClientIpResolver::default(),
    ));

    let is_silent = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let is_busy =
        json!([{ "checkOn": "CPU Usage (in %)", "filterType": "Greater Than", "value": 90 }]);
    let mut keys = Vec::new();
    for (filters, title) in [
        (&is_silent, "web-1 is silent"),
        (&is_busy, "web-1 is busy"),
        (&is_silent, "db-1 is silent"),
    ] {
        let monitor = project
            .monitor_titled("Server", json!({}), filters.clone(), title)
            .await?;
        keys.push(project.give_key(monitor, "serverMonitorSecretKey").await?);
    }
    // All reported until the payment failed.
    sqlx::query(
        r#"UPDATE "Monitor" SET "serverMonitorRequestReceivedAt" = now() - interval '9 days'"#,
    )
    .execute(&pool)
    .await?;
    let subscription = |status: &'static str| {
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = $2 WHERE "_id" = $1"#,
        )
        .bind(project.id)
        .bind(status)
        .execute(&pool)
    };
    let report = json!({ "serverMonitorResponse": {
        "hostname": "web-1",
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 99, "cores": 4 },
            "memoryMetrics": { "percentUsed": 10, "total": 8, "free": 7, "used": 1 },
            "diskMetrics": [],
        },
    } })
    .to_string();
    let report_of = |key: Uuid| format!("/server-monitor/response/ingest/{key}");
    let search = CheckServerOnlineStatusExecutor::new(
        pool.clone(),
        project.evaluator.clone(),
        cache.clone(),
        cache,
    );
    let job = find_job_spec(SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB, false).ok_or("the job")?;
    let run = WorkerJobContext::new(job.name, job.queue, json!({}), JobDeadline::none());

    subscription("unpaid").await?;
    // web-1 is up all the time, db-1 went down.
    for key in &keys[..2] {
        let answer = posted(&app, &report_of(*key), report.clone()).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})));
    }
    assert_eq!(project.judge_reports().await?, 0);
    assert_eq!(search.execute(job, &run).await?.records_processed, 0);
    assert_eq!(project.incidents().await?, 0);

    subscription("active").await?;
    // The search may come before the next report does.
    assert_eq!(search.execute(job, &run).await?.records_processed, 1);
    assert_eq!(project.titles().await?, ["db-1 is silent"]);
    for key in &keys[..2] {
        let answer = posted(&app, &report_of(*key), report.clone()).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})));
    }
    assert_eq!(project.judge_reports().await?, 2);
    assert_eq!(project.titles().await?, ["db-1 is silent", "web-1 is busy"]);
    Ok(())
}

/// A health endpoint that breaks answers 200 with nothing in it, or with a number, and a website
/// with an empty page. The monitor that looks for "healthy" goes offline, from the probe's request
/// to the incident (#17128, #17505).
#[tokio::test]
async fn an_answer_of_nothing_has_its_incident() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;
    let probe_id = probe.to_string();
    let config = ProbeConfig::from_env(
        &EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", probe_id.as_str()),
            ("PROBE_KEY", "a-valid-random-key-for-the-test"),
        ]),
        None,
    )?;
    let checks = MonitorExecutor::from_config(&config).with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1/32").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    // An endpoint that answers with what it is asked.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let echo = |RawQuery(answer): RawQuery| async move { answer.unwrap_or_default() };
    let endpoint = Router::new().route("/", get(echo));
    let server = tokio::spawn(async move { axum::serve(listener, endpoint).await });

    let is_down = json!([{
        "checkOn": "Response Body",
        "filterType": "Not Contains",
        "value": "healthy",
    }]);
    let echoed = "The answer is '{{responseBody.data}}'";
    let empty = "The page is not the shop's";
    for (kind, title, answer, incidents) in [
        ("API", echoed, "healthy", 0),
        ("API", echoed, "", 1),
        ("API", echoed, "0", 2),
        ("API", echoed, "down", 3),
        ("Website", empty, "healthy", 3),
        ("Website", empty, "", 4),
    ] {
        let url = json!({ "_type": "URL", "value": format!("http://{address}/?{answer}") });
        let step = json!({ "monitorDestination": url, "requestType": "GET" });
        let monitor = project
            .monitor_titled(kind, step, is_down.clone(), title)
            .await?;
        project.assign(monitor, probe).await?;
        let steps: Value =
            sqlx::query_scalar(r#"SELECT "monitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
                .bind(monitor)
                .fetch_one(&pool)
                .await?;
        let monitor = json!({
            "_id": monitor,
            "projectId": project.id,
            "monitorType": kind,
            "monitorSteps": steps,
        });
        for check in checks.execute_monitor_json(&monitor, &probe_id).await {
            let report = json!({
                "probeId": probe,
                "probeKey": "probe-key",
                "probeMonitorResponse": check,
            });
            let uri = "/probe-ingest/probe/response/ingest";
            let (status, _) = posted(&app, uri, report.to_string()).await?;
            assert_eq!(status, StatusCode::OK);
        }
        assert_eq!(project.judge_reports().await?, 1);
        assert_eq!(project.incidents().await?, incidents, "{kind} {answer}");
    }
    server.abort();
    assert_eq!(
        project.titles().await?,
        [
            "The answer is ''",
            // A number has no field.
            "The answer is '{{responseBody.data}}'",
            "The answer is 'down'",
            empty,
        ]
    );
    Ok(())
}

/// An alert sent as a form is judged as the object its names say: `alert[name]` is
/// `requestBody.alert.name` to a criterion and to a title (#17027).
#[tokio::test]
async fn an_alert_sent_as_a_form_is_judged_by_its_nested_fields() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool).await?;
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;
    let monitor = project
        .monitor_titled(
            "Incoming Request",
            json!({}),
            json!([{
                "checkOn": "JavaScript Expression",
                "filterType": "Evaluates To True",
                "value": r#""{{requestBody.alert.name}}" === "CPU""#,
            }]),
            "CPU alert: {{requestBody.alert.name}} on {{requestBody.alert.host}}",
        )
        .await?;
    let key = project
        .give_key(monitor, "incomingRequestSecretKey")
        .await?;
    let uri = format!("/monitors/incoming-request/{key}");
    let form = "application/x-www-form-urlencoded";
    for (sent, titles) in [
        ("alert[name]=Disk&alert[host]=web-1", vec![]),
        (
            "alert[name]=CPU&alert[host]=web-1&tags[]=a&tags[]=b",
            vec!["CPU alert: CPU on web-1"],
        ),
    ] {
        let (status, _) = posted_as(&app, &uri, form, sent.to_string()).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(project.judge_reports().await?, 1);
        assert_eq!(project.titles().await?, titles, "{sent}");
    }
    Ok(())
}

/// A backup job's heartbeat is searched, and written into a title, as it was sent: neither the
/// queue nor the sweep that judges it again changes the order of its fields (#17101).
#[tokio::test]
async fn a_heartbeat_is_judged_with_its_fields_in_the_order_they_were_sent() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let sent = r#"{"status":"failed","job":"nightly-backup","result":{"files":12,"bytes":0}}"#;
    let piece = r#""status":"failed","job""#;
    for is_kept in [true, false] {
        let app = project.report_routes(probe, is_kept).await?;
        for (filter_type, title) in [
            ("Contains", "Backup failed: {{requestBody.result}}"),
            ("Not Contains", "All is well"),
        ] {
            let monitor = project
                .monitor_titled(
                    "Incoming Request",
                    json!({}),
                    json!([
                        { "checkOn": "Incoming Request", "filterType": "Recieved In Minutes", "value": "30" },
                        { "checkOn": "Request Body", "filterType": filter_type, "value": piece },
                    ]),
                    title,
                )
                .await?;
            let key = project
                .give_key(monitor, "incomingRequestSecretKey")
                .await?;
            let uri = format!("/monitors/incoming-request/{key}");
            let (status, _) = posted(&app, &uri, sent.to_string()).await?;
            assert_eq!(status, StatusCode::OK);
        }
        assert_eq!(project.judge_reports().await?, 2);
    }
    let title = "Backup failed: {\n  \"files\": 12,\n  \"bytes\": 0\n}";
    assert_eq!(project.titles().await?, [title, title]);
    assert_eq!(project.offline_monitors().await?, 2);

    let sweep = CheckHeartbeat::new(
        pool,
        project.evaluator.clone(),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let ctx = WorkerJobContext::new(
        CHECK_HEARTBEAT,
        QueueName::WorkerCritical,
        json!({}),
        JobDeadline::none(),
    );
    assert_eq!(sweep.sweep(&ctx, Utc::now()).await?.judged, 4);
    assert_eq!(project.offline_monitors().await?, 2);
    assert_eq!(project.incidents().await?, 2);
    Ok(())
}

/// Without Valkey a request that was answered with 200 is judged by the next server when this one
/// is stopped or killed before its turn, and judged once (#17510).
#[tokio::test]
async fn a_request_is_judged_after_a_restart_that_came_before_its_turn() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mut project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let queue = PgMonitorIngestQueueSink::new(pool.clone());
    for (has_no_job, incidents) in [(false, 1), (true, 2)] {
        let monitor = project
            .monitor(
                "Incoming Request",
                json!({}),
                json!([{ "checkOn": "Request Body", "filterType": "Contains", "value": "down" }]),
            )
            .await?;
        let key = project
            .give_key(monitor, "incomingRequestSecretKey")
            .await?;
        let app = project.report_routes(probe, true).await?;
        let uri = format!("/monitors/incoming-request/{key}");
        let (status, _) = posted(&app, &uri, r#"{ "web-1": "down" }"#.to_string()).await?;
        assert_eq!(status, StatusCode::OK);
        if has_no_job {
            // Killed between keeping the request and queueing its job.
            sqlx::query(r#"DELETE FROM "ou_jobs" WHERE "status" = 'queued'"#)
                .execute(&pool)
                .await?;
        }

        project.waiting =
            IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default());
        queue_jobs_of_left_waiting(&project.waiting, &pool, &queue).await?;
        assert_eq!(project.judge_reports().await?, 1);
        assert_eq!(project.incidents().await?, incidents);
        queue_jobs_of_left_waiting(&project.waiting, &pool, &queue).await?;
        assert_eq!(project.judge_reports().await?, 0, "nothing is left");
    }
    Ok(())
}

/// An email as SendGrid's Inbound Parse posts it: a form of its `fields`, the headers as one text.
/// The type of the body and the body.
fn sendgrid_form(fields: &[(&str, &str)]) -> (&'static str, String) {
    let part = |(name, value): &(&str, &str)| {
        format!("--mail\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
    };
    let parts: String = fields.iter().map(part).collect();
    (
        "multipart/form-data; boundary=mail",
        format!("{parts}--mail--\r\n"),
    )
}

fn email_webhook() -> String {
    format!("/probe-ingest/incoming-email/sendgrid/{EMAIL_WEBHOOK_SECRET}")
}

/// What the last Node server made of emails posted to it: the jobs it queued, and what the monitor
/// then kept of its last email.
const NODE_EMAILS: &str = include_str!("../fixtures/node_inbound_emails.json");

/// A monitor keeps of its last email what Node kept: bare addresses, the headers by name, what the
/// attachments are called, and `[REDACTED]` for its own address (#17129, #17212).
#[tokio::test]
async fn an_email_is_kept_as_node_keeps_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = Project::new(pool.clone()).await?;
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;
    let is_down =
        json!([{ "checkOn": "Email Subject", "filterType": "Equal To", "value": "down" }]);
    let monitor = project
        .monitor("Incoming Email", json!({}), is_down)
        .await?;
    let id_json = |id: Uuid| json!({ "_type": "ObjectID", "value": id });

    let emails: Vec<Value> = serde_json::from_str(NODE_EMAILS)?;
    let mut compared = 0;
    // A monitor that is paused keeps its last email all the same: the first is sent to one, too.
    let to_a_paused_monitor = emails.iter().take(1).map(|email| (email, true));
    for (email, is_paused) in emails
        .iter()
        .map(|email| (email, false))
        .chain(to_a_paused_monitor)
    {
        let name = &email["name"];
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingEmailSecretKey" = $2,
                   "incomingEmailCustomLocalPart" = $3, "disableActiveMonitoring" = $4,
                   "incomingEmailMonitorRequest" = NULL, "incomingEmailMonitorLastEmailReceivedAt" = NULL
               WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(email["monitor"]["key"].as_str())
        .bind(email["monitor"]["name"].as_str())
        .bind(is_paused)
        .execute(&pool)
        .await?;
        let of = |field: &str| email[field].as_str().unwrap_or_default().to_string();
        let sent_at = Utc::now();
        let (status, _) = posted_as(&app, &email_webhook(), &of("type"), of("body")).await?;
        assert_eq!(status.as_u16(), email["status"], "{name}");
        let jobs = email["jobs"].as_array().ok_or("the jobs of the email")?;
        assert_eq!(project.judge_reports().await?, jobs.len(), "{name}");

        let node = jobs.iter().find_map(|job| job.get("stored"));
        let (kept, last_email_at): (Option<Value>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT "incomingEmailMonitorRequest", "incomingEmailMonitorLastEmailReceivedAt"
               FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&pool)
        .await?;
        assert_eq!(last_email_at.is_some(), node.is_some(), "{name}");
        let mut kept: Option<Map<String, Value>> = kept.map(serde_json::from_value).transpose()?;
        if let Some(kept) = &mut kept {
            for (field, value) in [
                ("projectId", id_json(project.id)),
                ("monitorId", id_json(monitor)),
                ("onlyCheckForIncomingEmailReceivedAt", json!(false)),
            ] {
                assert_eq!(kept.remove(field), Some(value), "{name}: {field}");
            }
            for field in ["emailReceivedAt", "checkedAt", "dataReceivedAt"] {
                let at = kept.remove(field).ok_or("a time of the email")?;
                let at: DateTime<Utc> = serde_json::from_value(at)?;
                assert!((at - sent_at).num_seconds().abs() < 30, "{name}: {field}");
            }
            compared += 1;
        }
        assert_eq!(kept.map(Value::Object).as_ref(), node, "{name}");
    }
    assert!(compared > 15, "{compared} emails were kept");
    Ok(())
}

/// A heartbeat and an email are judged as they were sent. In what their monitors and logs keep of
/// them, somebody who only reads finds no password, no key and no address that takes in more of
/// them (#17101, #17129, #17162).
#[tokio::test]
async fn who_only_reads_a_monitor_finds_no_secret_in_what_it_received() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let logs = Arc::new(MonitoringLogs::default());
    let mut project = Project::new(pool.clone()).await?;
    project.evaluator = project.evaluator.with_monitor_log_writer(logs.clone());
    let probe = project.probe().await?;
    let app = project.report_routes(probe, true).await?;

    let has_failed = json!([{
        "checkOn": "Request Body",
        "filterType": "Contains",
        "value": r#""status":"failed","job""#,
    }]);
    let job = project
        .monitor("Incoming Request", json!({}), has_failed)
        .await?;
    let job_key = project.give_key(job, "incomingRequestSecretKey").await?;
    let address = format!("/monitors/incoming-request/{job_key}");
    let body = format!(
        r#"{{"status":"failed","job":"backup","password":"for-the-backup","sentTo":"{address}"}}"#
    );
    let (status, _) = posted(&app, &address, body).await?;
    assert_eq!(status, StatusCode::OK);

    let is_down =
        json!([{ "checkOn": "Email Subject", "filterType": "Equal To", "value": "down" }]);
    let mailbox = project
        .monitor("Incoming Email", json!({}), is_down)
        .await?;
    let mailbox_key = project.give_key(mailbox, "incomingEmailSecretKey").await?;
    let address = format!("monitor-{mailbox_key}@{EMAIL_DOMAIN}");
    let (content_type, body) = sendgrid_form(&[
        ("to", &address),
        ("from", "cron@shop.example"),
        ("subject", "down"),
        ("text", &format!("Sent to {address}")),
    ]);
    let (status, _) = posted_as(&app, &email_webhook(), content_type, body).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(project.judge_reports().await?, 2);
    assert_eq!(project.offline_monitors().await?, 2);

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    );
    let mut reader =
        InteractionProps::for_user(Uuid::new_v4().to_string(), Some(project.id.to_string()));
    reader.user_tenant_access_permission.insert(
        project.id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadProjectMonitor")],
            is_sso_sign_in_awaited: false,
        },
    );
    let read = async |monitor: Uuid, column: &str| -> TestResult<Value> {
        let table = find_table("Monitor").ok_or("the table of the monitors")?;
        let select = Map::from_iter([(column.to_string(), json!(true))]);
        let row = service
            .find_one_by_id(table, monitor, Some(&select), &reader)
            .await?;
        Ok(row.ok_or("the monitor")?[column].clone())
    };
    let request = read(job, "incomingMonitorRequest").await?;
    assert_eq!(
        request["requestBody"],
        json!({
            "status": "failed",
            "job": "backup",
            "password": "[REDACTED]",
            "sentTo": "/monitors/incoming-request/[REDACTED]",
        })
    );
    let email = read(mailbox, "incomingEmailMonitorRequest").await?;
    let masked = format!("monitor-[REDACTED]@{EMAIL_DOMAIN}");
    assert_eq!(email["emailTo"], masked);
    assert_eq!(email["emailBody"], format!("Sent to {masked}"));

    let logged = logs.rows.lock().clone();
    assert_eq!(logged.len(), 2);
    let keys = [job_key, mailbox_key].map(|key| key.to_string());
    for kept in [&request, &email].into_iter().chain(&logged) {
        let kept = kept.to_string();
        for secret in ["for-the-backup", "requestBodyText", &keys[0], &keys[1]] {
            assert!(!kept.contains(secret), "{secret}: {kept}");
        }
    }
    // The request as it came is there for the next look at the monitor alone.
    assert!(read(job, "incomingMonitorRequestAsReceived").await.is_err());
    Ok(())
}

/// What an email opened, and what Monitoring Logs say of an email that opened nothing.
const OPENED: &str = "";
const DELIVERED_BEFORE: &str = "This email was delivered before and already opened this incident.";
const ANSWER: &str = "This email is a reply in the thread that opened this incident, so it was added to the incident as a private note instead of opening a new one.";
const ANSWER_DELIVERED_BEFORE: &str =
    "This reply was delivered before and was already added as a note, so it opened no incident.";
const AUTOMATIC_ANSWER: &str =
    "This email is an automatic reply, such as an out-of-office message, so it opened no incident.";
const TOO_MANY: &str = "This monitor opened 20 incidents from emails in the past hour, the most it opens in an hour, so this email opened none.";

/// An Incoming Email monitor that opens an incident and an alert for every email, and what is
/// sent to it.
struct Mailbox {
    project: Project,
    app: Router,
    monitor: Uuid,
    address: String,
    logs: Arc<MonitoringLogs>,
}

impl Mailbox {
    async fn new(pool: PgPool) -> TestResult<Self> {
        let logs = Arc::new(MonitoringLogs::default());
        let mut project = Project::new(pool).await?;
        project.evaluator = project
            .evaluator
            .with_cache(Arc::new(LocalCacheBackend::new(100)))
            .with_monitor_log_writer(logs.clone());
        let probe = project.probe().await?;
        let app = project.report_routes(probe, true).await?;
        let title = "{{emailSubject}} from {{emailFrom}}";
        let criteria = json!({
            "id": Uuid::new_v4(),
            "name": "Every email",
            "filterCondition": "All",
            "filters": [{ "checkOn": "Email From Address", "filterType": "Contains", "value": "@" }],
            "openForEveryEmail": true,
            "createIncidents": true,
            "incidents": [{
                "id": "incident",
                "title": title,
                "description": "",
                "incidentSeverityId": project.severity,
            }],
            "createAlerts": true,
            "alerts": [{
                "id": "alert",
                "title": title,
                "description": "",
                "alertSeverityId": project.alert_severity,
            }],
        });
        let monitor = project
            .monitor_judged_by("Incoming Email", json!({}), criteria)
            .await?;
        let key = project.give_key(monitor, "incomingEmailSecretKey").await?;
        Ok(Self {
            project,
            app,
            monitor,
            address: format!("monitor-{key}@{EMAIL_DOMAIN}"),
            logs,
        })
    }

    /// Sends an email with these `headers` through the webhook and judges it: what the
    /// monitor's log says of it, the same of the incident and of the alert.
    async fn receive(
        &self,
        from: &str,
        subject: &str,
        headers: &str,
        text: &str,
    ) -> TestResult<String> {
        let (content_type, body) = sendgrid_form(&[
            ("headers", headers),
            ("to", &self.address),
            ("from", from),
            ("subject", subject),
            ("text", text),
        ]);
        let (status, _) = posted_as(&self.app, &email_webhook(), content_type, body).await?;
        assert_eq!(status, StatusCode::OK);
        self.logs.rows.lock().clear();
        assert_eq!(self.project.judge_reports().await?, 1);

        let row = self.logs.rows.lock().pop().ok_or("a row of its log")?;
        let log: Value = serde_json::from_str(row["logBody"].as_str().unwrap_or_default())?;
        let said = |kind: &str| {
            let events = log["evaluationSummary"]["events"].as_array();
            let events = events.into_iter().flatten();
            let skipped = events.filter(|event| event["type"] == format!("{kind}-skipped"));
            let messages: Vec<&str> = skipped
                .filter_map(|event| event["message"].as_str())
                .collect();
            messages.join(" ")
        };
        let of_incident = said("incident");
        assert_eq!(of_incident.replace("incident", "alert"), said("alert"));
        Ok(of_incident)
    }

    /// How many incidents there are and how many notes of them, the same of the alerts.
    async fn opened(&self) -> TestResult<(i64, i64)> {
        let mut opened = Vec::new();
        for kind in ["Incident", "Alert"] {
            let records = self.project.rows(kind).await?;
            let notes = self.project.rows(&format!("{kind}InternalNote")).await?;
            opened.push((records, notes));
        }
        assert_eq!(opened[0], opened[1]);
        Ok(opened[0])
    }

    /// Resolves all that is open.
    async fn resolve_all(&self) -> TestResult {
        for kind in ["Incident", "Alert"] {
            let sql = format!(
                r#"UPDATE "{kind}" SET "current{kind}StateId" = (SELECT "_id" FROM "{kind}State"
                       WHERE "projectId" = $1 AND "isResolvedState") WHERE "projectId" = $1"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(self.project.id)
                .execute(&self.project.pool)
                .await?;
        }
        Ok(())
    }
}

/// With "Open a new incident for every email" on, a new email opens an incident and an alert. A
/// second delivery of it, an answer and an out-of-office message open nothing: an answer is kept
/// as a note, and Monitoring Logs say why nothing was opened (#17160).
#[tokio::test]
async fn every_new_email_opens_an_incident_and_no_answer_to_one_does() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mailbox = Mailbox::new(pool.clone()).await?;
    let printer = "Message-ID: <printer@shop.example>";
    let answer = "Message-ID: <answer@shop.example>\nIn-Reply-To: <printer@shop.example>";
    let fixed =
        "It is fixed\n\nOn Wed, 23 Dec 2026 at 02:00, Sam <sam@shop.example> wrote:\n> Paper jam\n";
    // Who sent an email, what about, its headers and its text; what the log says of it; and how
    // many incidents, and notes on them, there are then.
    for (from, subject, headers, text, said, opened) in [
        (
            "Sam <sam@shop.example>",
            "Printer broken",
            printer,
            "Paper jam",
            OPENED,
            (1, 0),
        ),
        // A mail server sends an email again when it got no answer in time.
        (
            "Sam <sam@shop.example>",
            "Printer broken",
            printer,
            "Paper jam",
            DELIVERED_BEFORE,
            (1, 0),
        ),
        (
            "\"Doe, Jane\" <Jane@Shop.Example>",
            "Re: Printer broken",
            answer,
            fixed,
            ANSWER,
            (1, 1),
        ),
        (
            "\"Doe, Jane\" <Jane@Shop.Example>",
            "Re: Printer broken",
            answer,
            fixed,
            ANSWER_DELIVERED_BEFORE,
            (1, 1),
        ),
        // An answer to the answer, which names that alone.
        (
            "sam@shop.example",
            "Re: Printer broken",
            "Message-ID: <thanks@shop.example>\nIn-Reply-To: <answer@shop.example>",
            "Thanks",
            ANSWER,
            (1, 2),
        ),
        (
            "jane@shop.example",
            "Out of office: Printer broken",
            "In-Reply-To: <printer@shop.example>\nAuto-Submitted: auto-replied",
            "Back on Monday",
            AUTOMATIC_ANSWER,
            (1, 2),
        ),
        // What tools and mailing lists say of their emails makes none an answer.
        (
            "CRON <Cron@Shop.Example>",
            "Nightly report",
            "Auto-Submitted: auto-generated",
            "",
            OPENED,
            (2, 2),
        ),
        (
            "\"Cron, Night\" <cron@shop.example>",
            "Backup",
            "Precedence: bulk\nReturn-Path: <>",
            "",
            OPENED,
            (3, 2),
        ),
        (
            "cron@shop.example",
            "Digest",
            "Precedence: list\nX-Auto-Response-Suppress: All",
            "",
            OPENED,
            (4, 2),
        ),
    ] {
        let log = mailbox.receive(from, subject, headers, text).await?;
        assert_eq!(log, said, "{subject}: {headers}");
        assert_eq!(mailbox.opened().await?, opened, "{subject}: {headers}");
    }
    assert_eq!(
        mailbox.project.titles().await?,
        [
            "Printer broken from sam@shop.example",
            "Nightly report from cron@shop.example",
            "Backup from cron@shop.example",
            "Digest from cron@shop.example",
        ]
    );
    let notes: Vec<String> =
        sqlx::query_scalar(r#"SELECT "note" FROM "IncidentInternalNote" ORDER BY "createdAt""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        notes,
        [
            "**jane@shop.example** replied by email:\n\nIt is fixed",
            "**sam@shop.example** replied by email:\n\nThanks",
        ]
    );

    // An answer opens its own once all its thread opened is resolved.
    mailbox.resolve_all().await?;
    let again = "In-Reply-To: <answer@shop.example>\nReferences: <printer@shop.example>\n\t<answer@shop.example>";
    let log = mailbox
        .receive("sam@shop.example", "Re: Printer broken", again, "Again")
        .await?;
    assert_eq!((log.as_str(), mailbox.opened().await?), (OPENED, (5, 2)));
    Ok(())
}

/// An answer to an email that Node opened an incident for, before the upgrade, is added to it.
#[tokio::test]
async fn an_answer_is_added_to_the_incident_that_node_opened() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let mailbox = Mailbox::new(pool.clone()).await?;
    // As Node writes them: the fingerprint is the one it gives to the email `<a@b>`.
    let project = mailbox.project.id;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "seriesFingerprint",
               "incidentSeverityId", "currentIncidentStateId")
           SELECT gen_random_uuid(), 1, '{project}', 'Old', 'old-{project}', 'email:e7d53def71314a59', '{severity}', "_id"
           FROM "IncidentState" WHERE "projectId" = '{project}' AND "isCreatedState";
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
           SELECT "_id", '{monitor}' FROM "Incident" WHERE "projectId" = '{project}';
           INSERT INTO "Alert" ("_id", "version", "projectId", "title", "seriesFingerprint", "monitorId",
               "alertSeverityId", "currentAlertStateId")
           SELECT gen_random_uuid(), 1, '{project}', 'Old', 'email:e7d53def71314a59', '{monitor}', '{alert_severity}', "_id"
           FROM "AlertState" WHERE "projectId" = '{project}' AND "isCreatedState";"#,
        severity = mailbox.project.severity,
        alert_severity = mailbox.project.alert_severity,
        monitor = mailbox.monitor,
    )))
    .execute(&pool)
    .await?;
    let log = mailbox
        .receive(
            "sam@shop.example",
            "Re: Old",
            "In-Reply-To: <a@b>",
            "Still so",
        )
        .await?;
    assert_eq!((log.as_str(), mailbox.opened().await?), (ANSWER, (1, 1)));

    // Emails open twenty in an hour, then no more: a mail loop does not page all night.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Incident" ("version", "projectId", "title", "slug", "seriesFingerprint",
               "incidentSeverityId", "currentIncidentStateId")
           SELECT 1, "projectId", 'Loop', 'loop-' || n || "projectId"::text, 'email:' || n, "incidentSeverityId",
               "currentIncidentStateId" FROM "Incident", generate_series(1, 18) n WHERE "projectId" = '{project}';
           INSERT INTO "IncidentMonitor" ("incidentId", "monitorId")
           SELECT "_id", '{monitor}' FROM "Incident" WHERE "projectId" = '{project}' AND "title" = 'Loop';
           INSERT INTO "Alert" ("version", "projectId", "title", "seriesFingerprint", "monitorId",
               "alertSeverityId", "currentAlertStateId")
           SELECT 1, "projectId", 'Loop', 'email:' || n, "monitorId", "alertSeverityId", "currentAlertStateId"
           FROM "Alert", generate_series(1, 18) n WHERE "projectId" = '{project}';"#,
        monitor = mailbox.monitor,
    )))
    .execute(&pool)
    .await?;
    for (said, opened) in [(OPENED, (20, 1)), (TOO_MANY, (20, 1))] {
        let log = mailbox.receive("a@shop.example", "Loop", "", "").await?;
        assert_eq!((log.as_str(), mailbox.opened().await?), (said, opened));
    }
    Ok(())
}
