//! The workflow step "Verify Production Health" over PostgreSQL and ClickHouse (#17451): what a
//! service sent over OTLP in the last minutes, and what a run of a workflow makes of it. How the
//! step judges what was read is compared with Node beside its code, in ou-workflow.

use crate::common::TestResult;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    format_clickhouse_datetime, format_clickhouse_datetime64, ClickHouseClient, WalConfig,
};
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_domain_platform::production_health::LiveProductionHealth;
use ou_domain_platform::testing::ensure_project;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::decode_traces_json;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use ou_workflow::{
    InMemoryWorkflowQueue, InMemoryWorkflowStore, LiveIntegrationBackend, ProductionHealthQuery,
    ProductionHealthReader, WorkflowEngine, WorkflowError,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

const SPANS: &str = "SpanItemV3";
const EXCEPTIONS: &str = "ExceptionItemV3";
const CHANGES: &str = "ChangeEventV1";
const OLD: &str = "1.4.0";
const NEW: &str = "1.5.0";

/// A server that takes telemetry in and runs workflows.
struct Server {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    ingest: OtlpIngestService,
    reader: Arc<LiveProductionHealth>,
    _databases: (TestPgDatabase, TestClickHouseDatabase, TempDir),
}

/// The service "checkout" of a project of its own.
struct Checkout<'a> {
    server: &'a Server,
    project: Uuid,
    service: Uuid,
}

impl Server {
    /// A server whose ClickHouse has `tables` alone.
    async fn with_tables(tables: &[&str]) -> TestResult<Option<Self>> {
        let Some((postgres, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let Some((telemetry, clickhouse)) = fresh_clickhouse_tables(tables).await? else {
            return Ok(None);
        };
        let wal = tempfile::tempdir()?;
        let log = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(wal.path())))?;
        let ingest = OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: Arc::new(InMemoryKeyStore::default()),
            rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::new(InMemoryBudgetGate::default()),
            scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
            wal_writer: Arc::new(log),
            encryption_secret: "production-health-test-secret".to_string(),
            max_wire_bytes: 50 * 1024 * 1024,
            max_decompressed_bytes: 64 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(PgTelemetryServiceStore::new(pool.clone())),
                Arc::new(LocalCacheBackend::new(1_000)),
            )),
        };
        let reader = LiveProductionHealth::new(pool.clone(), service(&pool), clickhouse.clone());
        Ok(Some(Self {
            pool,
            clickhouse,
            ingest,
            reader: Arc::new(reader),
            _databases: (postgres, telemetry, wal),
        }))
    }

    async fn start() -> TestResult<Option<Self>> {
        Self::with_tables(&[SPANS, EXCEPTIONS, CHANGES]).await
    }

    async fn checkout(&self) -> TestResult<Checkout<'_>> {
        let (project, service) = (Uuid::new_v4(), Uuid::new_v4());
        ensure_project(&self.pool, project).await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'checkout', $3, NOW(), NOW())"#,
        )
        .bind(service)
        .bind(project)
        .bind(format!("checkout-{}", service.simple()))
        .execute(&self.pool)
        .await?;
        Ok(Checkout {
            server: self,
            project,
            service,
        })
    }
}

fn service(pool: &PgPool) -> Arc<PgService> {
    let executor = SqlxPgExecutor::new(pool.clone(), None);
    Arc::new(PgService::new(
        Arc::new(executor),
        PgServiceConfig::default(),
    ))
}

impl Checkout<'_> {
    /// Sends `spans` as the release `version` of the service does, and stores them.
    async fn send(&self, version: &str, spans: &[Value]) -> TestResult {
        let attribute =
            |key: &str, value: &str| json!({ "key": key, "value": { "stringValue": value } });
        let sent = json!({ "resourceSpans": [{
            "resource": { "attributes": [
                attribute("service.name", "checkout"),
                attribute("service.version", version),
            ] },
            "scopeSpans": [{ "spans": spans }],
        }] });
        let key = AuthorizedIngest {
            policy: TelemetryIngestionKeyPolicy {
                ingestion_key_id: Uuid::new_v4().to_string(),
                project_id: self.project.to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                pinned_service_name: None,
                is_enabled: true,
                expires_at: None,
                allowed_origins: Vec::new(),
                requests_per_minute_limit: None,
            },
            resolved_client_origin: None,
            counted: BatchCount::default(),
        };
        let request = decode_traces_json(sent.to_string().as_bytes())?;
        let server = self.server;
        server
            .ingest
            .ingest_typed_traces(&key, &request, None)
            .await?;
        server
            .ingest
            .wal_writer
            .flush_and_drain(&server.clickhouse)
            .await?;
        Ok(())
    }

    /// The way a workflow goes on after the step, set up with `more`, and what the step returned.
    async fn verify(&self, more: Value) -> TestResult<(String, Value)> {
        let mut arguments = json!({ "service-id": self.service });
        if let (Some(all), Value::Object(more)) = (arguments.as_object_mut(), more) {
            all.extend(more);
        }
        let workflow = Uuid::new_v4().to_string();
        let workflows = InMemoryWorkflowStore::default();
        workflows.upsert_workflow(serde_json::from_value(json!({
            "id": workflow,
            "projectId": self.project,
            "name": "After a deployment",
            "isEnabled": true,
            "isArchived": false,
            "triggerId": "manual",
            "graph": {
                "nodes": [
                    { "id": "start", "componentId": "manual", "isTrigger": true, "arguments": {} },
                    {
                        "id": "verify", "componentId": "verify-production-health",
                        "isTrigger": false, "arguments": arguments,
                    },
                ],
                "edges": [
                    { "sourceNodeId": "start", "sourcePortId": "success", "targetNodeId": "verify" },
                ],
            },
        }))?);
        let queue = InMemoryWorkflowQueue::default();
        let mut engine = WorkflowEngine::in_memory(Arc::new(workflows), Arc::new(queue));
        let reader = Arc::clone(&self.server.reader) as Arc<dyn ProductionHealthReader>;
        engine.integration_backend =
            Arc::new(LiveIntegrationBackend::new().with_production_health_reader(reader));
        let asked = serde_json::from_value(json!({ "workflowId": workflow, "data": {} }))?;
        let run = engine.execute(asked).await?;
        let step = run
            .step_trace
            .iter()
            .find(|step| step.node_id == "verify")
            .ok_or_else(|| format!("the step did not run: {}", run.logs))?;
        Ok((step.execute_port.clone(), step.return_values.clone().into()))
    }
}

/// `at` as OTLP writes a time.
fn nanoseconds(at: DateTime<Utc>) -> String {
    at.timestamp_nanos_opt().unwrap_or_default().to_string()
}

/// A request the service answered in `took` milliseconds, `ago` seconds before `anchor`.
fn request_at(anchor: DateTime<Utc>, ago: i64, took: i64, has_failed: bool) -> Value {
    let id = Uuid::new_v4().simple().to_string();
    let start = anchor - Duration::seconds(ago);
    json!({
        "traceId": id,
        "spanId": id[..16],
        "name": "POST /checkout",
        "kind": 2,
        "startTimeUnixNano": nanoseconds(start),
        "endTimeUnixNano": nanoseconds(start + Duration::milliseconds(took)),
        "status": { "code": if has_failed { 2 } else { 1 } },
    })
}

/// A request the service answered in `took` milliseconds, `ago` seconds ago.
fn request(ago: i64, took: i64, has_failed: bool) -> Value {
    request_at(Utc::now(), ago, took, has_failed)
}

/// `request`, in which an exception was raised.
fn raising(mut request: Value) -> Value {
    let text = |key: &str, value: &str| json!({ "key": key, "value": { "stringValue": value } });
    request["events"] = json!([{
        "name": "exception",
        "timeUnixNano": request["startTimeUnixNano"],
        "attributes": [
            text("exception.type", "CardDeclined"),
            text("exception.message", "The card was declined"),
            text("exception.stacktrace", "CardDeclined: The card was declined\n    at pay (src/pay.js:10:5)"),
        ],
    }]);
    request
}

/// What one release had to do: `each` requests in each of its `buckets`, 30 seconds apart.
#[derive(Deserialize)]
struct Traffic {
    buckets: i64,
    each: i64,
    /// How many of a bucket's requests failed.
    failed: i64,
    /// How long its quickest request took, in milliseconds.
    took: i64,
    /// How many of a bucket's requests were slow, and by how much.
    slow: i64,
    slower: i64,
    exceptions: usize,
}

impl Traffic {
    fn spans(&self, anchor: DateTime<Utc>) -> Vec<Value> {
        let mut spans = Vec::new();
        for bucket in 0..self.buckets {
            for number in 0..self.each {
                let is_slow = number >= self.each - self.slow;
                let took = self.took + bucket % 5 + number + if is_slow { self.slower } else { 0 };
                spans.push(request_at(
                    anchor,
                    (bucket + 1) * 30,
                    took,
                    number < self.failed,
                ));
            }
        }
        for span in spans.iter_mut().take(self.exceptions) {
            *span = raising(span.take());
        }
        spans
    }
}

/// Two releases, and what the last Node build answered of them.
#[derive(Deserialize)]
struct Comparison {
    name: String,
    baseline: Option<Traffic>,
    canary: Option<Traffic>,
    port: String,
    answer: Value,
}

/// A new release is judged beside the old one by what both sent over OTLP, whose version is an
/// attribute of the resource; and the step answers what Node answered of the same requests.
#[tokio::test]
async fn a_release_is_judged_as_the_last_node_build_judged_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let comparisons: Vec<Comparison> =
        serde_json::from_str(include_str!("fixtures/node_production_health.json"))?;
    assert_eq!(comparisons.len(), 9);
    for comparison in comparisons {
        let checkout = server.checkout().await?;
        let anchor = Utc::now();
        for (version, traffic) in [(OLD, &comparison.baseline), (NEW, &comparison.canary)] {
            if let Some(traffic) = traffic {
                checkout.send(version, &traffic.spans(anchor)).await?;
            }
        }
        let versions = json!({ "baseline-version": OLD, "canary-version": NEW });
        let (port, mut answer) = checkout.verify(versions).await?;
        let metrics = answer["metrics"].as_object_mut().ok_or("no metrics")?;
        assert_eq!(metrics.remove("serviceId"), Some(json!(checkout.service)));
        assert_eq!(metrics.remove("serviceName"), Some(json!("checkout")));
        let mut moment = |name: &str| -> TestResult<DateTime<Utc>> {
            let moment = metrics.remove(name).ok_or("a moment is missing")?;
            Ok(moment.as_str().unwrap_or_default().parse()?)
        };
        let window = moment("endTime")? - moment("startTime")?;
        assert_eq!(window, Duration::minutes(10));
        let found = (port.as_str(), &answer);
        let expected = (comparison.port.as_str(), &comparison.answer);
        assert_eq!(found, expected, "{}", comparison.name);
    }
    Ok(())
}

/// A service is judged by the requests that reached it, not by what it did inside them; and a
/// crash that was reported twice is one.
#[tokio::test]
async fn a_service_is_judged_by_the_requests_that_reach_it() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let checkout = server.checkout().await?;
    let mut spans = Vec::new();
    for number in 0..30 {
        let has_failed = number % 10 == 0;
        let mut request = request(60, 100 + number, has_failed);
        for _ in 0..10 {
            let mut inside = self::request(60, 5_000, false);
            inside["traceId"] = request["traceId"].clone();
            inside["parentSpanId"] = request["spanId"].clone();
            inside["kind"] = json!(1);
            spans.push(inside);
        }
        if has_failed {
            request = raising(request);
        }
        spans.push(request);
    }
    // Too long ago.
    spans.extend((0..50).map(|_| request(601, 100, true)));
    checkout.send(NEW, &spans).await?;
    let time = format_clickhouse_datetime64(Utc::now() - Duration::seconds(60));
    let second_report = json!({
        "_id": Uuid::new_v4(), "projectId": checkout.project, "primaryEntityId": checkout.service,
        "time": time, "duplicateOf": "the-first-report",
        "retentionDate": format_clickhouse_datetime(Utc::now() + Duration::days(15)),
    });
    server
        .clickhouse
        .insert_json_each_row_bytes(
            &format!("{EXCEPTIONS}Local"),
            second_report.to_string().as_bytes(),
        )
        .await?;

    let (port, answer) = checkout
        .verify(json!({ "max-p99-latency-ms": 500 }))
        .await?;
    assert_eq!(port, "regressed", "{answer}");
    let metrics = &answer["metrics"];
    for (name, expected) in [
        ("totalSpans", 30),
        ("errorSpans", 3),
        ("errorRatePercent", 10),
        ("exceptionCount", 3),
        ("exceptionRatePercent", 10),
    ] {
        assert_eq!(metrics[name], json!(expected), "{name} of {metrics}");
    }
    let slowest = metrics["p99LatencyMs"].as_f64().unwrap_or_default();
    assert!((100.0..=129.0).contains(&slowest), "{metrics}");
    assert_eq!(
        answer["breaches"],
        json!([{
            "kind": "error_rate",
            "metric": "error_rate_percent",
            "observed": 10,
            "threshold": 5,
            "message": "Span error rate 10% exceeds maximum 5% (3/30 spans).",
        }])
    );

    let (port, answer) = checkout
        .verify(json!({ "max-error-rate-percent": 10 }))
        .await?;
    assert_eq!(port, "healthy", "{answer}");
    Ok(())
}

/// A service that was archived is not there, nor is one of another project.
#[tokio::test]
async fn a_service_that_was_archived_is_refused() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let checkout = server.checkout().await?;
    checkout.send(NEW, &[request(60, 100, false)]).await?;
    assert_eq!(checkout.verify(json!({})).await?.0, "healthy");

    let of_somebody_else = Checkout {
        service: server.checkout().await?.service,
        ..checkout
    };
    sqlx::query(r#"UPDATE "Service" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(checkout.service)
        .execute(&server.pool)
        .await?;
    for checkout in [checkout, of_somebody_else] {
        let allowing = json!({ "allow-insufficient-data": true });
        let (port, answer) = checkout.verify(allowing).await?;
        assert_eq!(port, "regressed", "{answer}");
        assert_eq!(answer["verdict"], "Error");
        let id = checkout.service;
        let expected = format!("Service {id} was not found in this project.");
        assert_eq!(answer["summary"], json!(expected));
    }
    Ok(())
}

/// An SLO is judged by how fast its budget burnt in the step's window, not by what was last
/// stored, and one whose budget is used up is a breach however slowly it burns now; a monitor by
/// the status it is in.
#[tokio::test]
async fn the_slos_and_monitors_of_a_service_are_looked_at() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let checkout = server.checkout().await?;
    checkout.send(NEW, &[request(60, 100, false)]).await?;
    let (project, service) = (checkout.project, checkout.service);
    let [up, down, monitor, burning, used_up, archived, switched_off] =
        std::array::from_fn(|_| Uuid::new_v4());
    // The monitor was down for one minute of the last ten.
    let seeds = format!(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState", "isOfflineState")
           VALUES ('{up}', 1, '{project}', 'Operational', 'up', '#22c55e', 1, true, false),
                  ('{down}', 1, '{project}', 'Offline', 'down', '#ef4444', 2, false, true);
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "firstMeasuredAt")
           VALUES ('{monitor}', 1, '{project}', 'Checkout page', 'page', 'Website', '{up}', NOW() - interval '1 day');
           INSERT INTO "MonitorService" ("monitorId", "serviceId") VALUES ('{monitor}', '{service}');
           INSERT INTO "MonitorStatusTimeline" ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt")
           VALUES (gen_random_uuid(), 1, '{project}', '{monitor}', '{up}', NOW() - interval '1 day', NOW() - interval '5 minutes'),
                  (gen_random_uuid(), 1, '{project}', '{monitor}', '{down}', NOW() - interval '5 minutes', NOW() - interval '4 minutes'),
                  (gen_random_uuid(), 1, '{project}', '{monitor}', '{up}', NOW() - interval '4 minutes', NULL);
           INSERT INTO "ServiceLevelObjective" ("_id", "version", "projectId", "name", "slug", "sliType", "targetPercentage", "currentBurnRate", "sloStatus", "isArchived", "isEnabled")
           VALUES ('{burning}', 1, '{project}', 'Availability', 'a', 'Monitor Uptime', 99, 0.1, 'Healthy', false, true),
                  ('{used_up}', 1, '{project}', 'Orders', 'b', 'Monitor Uptime', 99, 0.5, 'Budget Exhausted', false, true),
                  ('{archived}', 1, '{project}', 'Archived', 'c', 'Monitor Uptime', 99, 50, 'Budget Exhausted', true, true),
                  ('{switched_off}', 1, '{project}', 'Switched off', 'd', 'Monitor Uptime', 99, 50, 'Budget Exhausted', false, false);
           INSERT INTO "ServiceLevelObjectiveMonitor" ("serviceLevelObjectiveId", "monitorId") VALUES ('{burning}', '{monitor}');
           INSERT INTO "ServiceLevelObjectiveService" ("serviceLevelObjectiveId", "serviceId")
           VALUES ('{burning}', '{service}'), ('{used_up}', '{service}'), ('{archived}', '{service}'), ('{switched_off}', '{service}');"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(seeds))
        .execute(&server.pool)
        .await?;

    let with_both = json!({ "check-slos": true, "check-monitors": true, "max-slo-burn-rate": 2 });
    let (port, answer) = checkout.verify(with_both.clone()).await?;
    assert_eq!(port, "regressed", "{answer}");
    assert_eq!(answer["metrics"]["slosChecked"], 2, "{answer}");
    assert_eq!(answer["metrics"]["monitorsChecked"], 1, "{answer}");
    let breaches = answer["breaches"].as_array().ok_or("no breaches")?;
    let said = |kind: &str| {
        let breach = breaches.iter().find(|breach| breach["kind"] == kind);
        breach.map(|breach| (&breach["metric"], &breach["observed"]))
    };
    assert_eq!(breaches.len(), 2, "{answer}");
    let burnt = Some((&json!("Availability"), &json!(10)));
    assert_eq!(said("slo_burn_rate"), burnt, "{answer}");
    let spent = Some((&json!("Orders"), &json!("Budget Exhausted")));
    assert_eq!(said("slo_budget_exhausted"), spent, "{answer}");

    let status = r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $1 WHERE "_id" = $2"#;
    sqlx::query(status)
        .bind(down)
        .bind(monitor)
        .execute(&server.pool)
        .await?;
    let monitors = json!({ "check-monitors": true });
    let (port, answer) = checkout.verify(monitors).await?;
    assert_eq!(port, "regressed", "{answer}");
    assert_eq!(answer["breaches"][0]["kind"], "monitor_unhealthy");
    assert_eq!(answer["breaches"][0]["observed"], "Offline");

    // Neither is looked at unasked.
    let (port, answer) = checkout.verify(json!({})).await?;
    assert_eq!(port, "healthy", "{answer}");
    Ok(())
}

/// Telemetry that cannot be read is never taken for a service without requests, also when the step
/// allows missing data: the workflow goes on at "Regressed", and says that it could not be read.
#[tokio::test]
async fn telemetry_that_cannot_be_read_is_never_healthy() -> TestResult {
    // ClickHouse refuses the question about the table that is not there.
    for table in [SPANS, EXCEPTIONS] {
        let server = ou_testkit::or_skip!(Server::with_tables(&[table]).await?);
        let checkout = server.checkout().await?;
        for mut step in [
            json!({}),
            json!({ "baseline-version": OLD, "canary-version": NEW }),
        ] {
            step["allow-insufficient-data"] = json!(true);
            let (port, answer) = checkout.verify(step.clone()).await?;
            assert_eq!(port, "regressed", "{table} alone, {step}: {answer}");
            assert_eq!(answer["verdict"], "Error", "{table} alone, {step}");
            let message =
                "OneUptime could not read this service's telemetry. Please try again in a moment.";
            assert_eq!(
                answer["breaches"],
                json!([{ "kind": "read_error", "message": message }]),
                "{table} alone, {step}"
            );
        }
    }
    Ok(())
}

/// The step reads as the workflow that runs it, so one that may not read services learns nothing
/// of them.
#[tokio::test]
async fn a_workflow_that_may_not_read_services_learns_nothing() -> TestResult {
    let server = ou_testkit::or_skip!(Server::start().await?);
    let checkout = server.checkout().await?;
    let query = ProductionHealthQuery {
        project_id: checkout.project.to_string(),
        service_id: checkout.service,
        start: Utc::now() - Duration::minutes(10),
        end: Utc::now(),
        versions: None,
        check_slos: false,
        check_monitors: false,
    };
    let project = checkout.project.to_string();
    let mut labels_only = InteractionProps {
        tenant_id: Some(project.clone()),
        user_type: UserType::Workflow,
        ..InteractionProps::default()
    };
    labels_only.user_tenant_access_permission.insert(
        project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ReadLabel")],
            ..UserTenantAccessPermission::default()
        },
    );
    let refused = server.reader.read_health(&query, &labels_only).await;
    assert!(
        matches!(refused, Err(WorkflowError::NotAuthorized(_))),
        "{refused:?}"
    );
    let read = server
        .reader
        .read_health(&query, &InteractionProps::root())
        .await?;
    assert!(read.is_some());
    Ok(())
}

/// A database that does not answer is an error too, in words for a person.
#[tokio::test]
async fn a_database_that_does_not_answer_is_no_healthy_service() -> TestResult {
    let nowhere = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(std::time::Duration::from_millis(25))
        .connect_lazy("postgres://127.0.0.1:1/unused")?;
    let clickhouse = ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let reader = LiveProductionHealth::new(nowhere.clone(), service(&nowhere), clickhouse);
    let query = ProductionHealthQuery {
        project_id: Uuid::new_v4().to_string(),
        service_id: Uuid::new_v4(),
        start: Utc::now() - Duration::minutes(10),
        end: Utc::now(),
        versions: None,
        check_slos: false,
        check_monitors: false,
    };
    let answer = reader.read_health(&query, &InteractionProps::root()).await;
    let said = match answer {
        Err(WorkflowError::Internal(said)) => said,
        other => return Err(format!("{other:?}").into()),
    };
    assert_eq!(
        said,
        "OneUptime could not read this service from its database. Please try again in a moment."
    );
    Ok(())
}
