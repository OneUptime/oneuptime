//! What agents and SDKs, OneUptime's own and other companies', send to a whole server, and what
//! OneUptime's pages, inventory and catalog read of it then.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, DurationRound, SecondsFormat, TimeDelta, Utc};
use ou_app::features::Composition;
use ou_app::ingest::build_otlp_runtime_for_composition;
use ou_app::{workers, AppServer};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_domain_core::cloud_reads::aws_changes::CloudAuditRecord;
use ou_domain_core::cloud_reads::lanes::{CloudAuditSink, StoreAuditRecords};
use ou_domain_platform::cloud_audit_security_events::PlatformCloudAuditSink;
use ou_domain_platform::security_log_scan::scan_logs_for_security_events;
use ou_ingest::auth::{CloudStreamConnection, OidcClaims, TelemetryState};
use ou_ingest::replay_valkey::{
    daily_project_byte_key, monthly_application_byte_key, ReplayValkey, ValkeyReplay,
};
use ou_monitor::evaluator::{
    EvaluationError, MonitorStatusWriter, PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::records::MonitorRecords;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use ou_telemetry_jobs::rum::replay_budget_metrics::PUBLISH_SESSION_REPLAY_BUDGET_METRICS;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tempfile::TempDir;
use uuid::Uuid;

use crate::support::{
    compose, composition, get, image, master_admin_cookie, mounted, on_a_stack_of_its_own,
    post_json, request, rows_once, send, signing_key, Services, TestResult, LIMIT,
};

const ENCRYPTION_SECRET: &str = concat!("telemetry-protocols-", "encryption-0123456789");
const CLUSTER_KEY: &str = concat!("telemetry-protocols-", "cluster-0123456789");

/// How a server over the ClickHouse database `database` is set: with session replay, of which a
/// project may send a million bytes a day.
fn settings(database: &str) -> [(&str, &str); 5] {
    [
        ("CLICKHOUSE_DATABASE", database),
        ("ENCRYPTION_SECRET", ENCRYPTION_SECRET),
        ("ONEUPTIME_SECRET", CLUSTER_KEY),
        ("SESSION_REPLAY_ENABLED_BY_DEFAULT", "true"),
        ("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY", "1000000"),
    ]
}

/// Keeps no monitor's status: these tests ask what alerts were opened.
#[derive(Debug)]
struct NoStatuses;

#[async_trait]
impl MonitorStatusWriter for NoStatuses {
    async fn current_status(&self, _: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn last_status(&self, _: &str) -> Result<Option<String>, EvaluationError> {
        Ok(None)
    }

    async fn change_status(&self, _: StatusChange) -> Result<StatusWrite, EvaluationError> {
        Ok(StatusWrite::Written)
    }
}

/// A whole server over databases of the test's own, and a project with an ingestion key.
struct Installation {
    server: AppServer,
    clickhouse: ClickHouseClient,
    pool: PgPool,
    project: Uuid,
    key: String,
    _files: TempDir,
    database: TestClickHouseDatabase,
    services: Services,
}

impl Installation {
    /// One whose ClickHouse holds `tables` only; `None` to skip.
    async fn with(tables: &[&str]) -> TestResult<Option<Self>> {
        let Some(services) = Services::start().await? else {
            return Ok(None);
        };
        let Some((database, clickhouse)) = fresh_clickhouse_tables(tables).await? else {
            return Ok(None);
        };
        let pool = services.db.connect().await?;
        let (project, key) = (Uuid::new_v4(), Uuid::new_v4().to_string());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "isSessionReplayAllowed")
               VALUES ($1, 1, 'Shop', $2, TRUE)"#,
        )
        .bind(project)
        .bind(format!("shop-{project}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TelemetryIngestionKey"
               ("version", "projectId", "name", "secretKey", "secretKeyHash", "keyType", "isEnabled")
               VALUES (1, $1, 'Agents', $2, $3, 'Server', true)"#,
        )
        .bind(project)
        .bind(ou_crypto::encrypt(&key, ENCRYPTION_SECRET))
        .bind(ou_crypto::legacy_hash_bare(&key, ENCRYPTION_SECRET))
        .execute(&pool)
        .await?;
        let files = image()?;
        let env = services.env(&settings(database.database()));
        let server = compose(&env, files.path(), Vec::new()).await?;
        mounted(&server).await?;
        Ok(Some(Self {
            server,
            clickhouse,
            pool,
            project,
            key,
            _files: files,
            database,
            services,
        }))
    }

    /// Posts `body`, which the server must take.
    async fn post(&self, path: &str, headers: &[(&str, &str)], body: &Value) -> TestResult {
        let answer = post_json(&self.server.router, path, body, headers).await?;
        assert!(answer.status.is_success(), "{path}: {}", answer.body);
        Ok(())
    }

    /// The texts in `column` of the project's rows of `table`.
    async fn texts(&self, table: &str, column: &str) -> TestResult<Vec<String>> {
        let sql = format!(
            r#"SELECT "{column}" FROM "{table}" WHERE "projectId" = $1 ORDER BY "{column}""#
        );
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.project)
            .fetch_all(&self.pool)
            .await?)
    }

    /// What the workers of the installation run on.
    async fn workers(&self) -> TestResult<Composition> {
        composition(&self.services, &settings(self.database.database())).await
    }

    /// A monitor of the project's that opens an alert when `filter` is met by what `step` reads:
    /// one on the metrics, the logs or the errors, as the step's name says (`metricMonitor`, ...).
    async fn monitor(
        &self,
        kind: &str,
        (name, step): (&str, Value),
        filter: Value,
    ) -> TestResult<Uuid> {
        let (status, severity): (Uuid, Uuid) = sqlx::query_as(
            r##"WITH status AS (
                   INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
                   VALUES (1, $1, 'Operational', 'operational-' || $1::text, '#22c55e', 1, TRUE) RETURNING "_id"
               ), severity AS (
                   INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
                   VALUES (1, $1, 'High', 'high-' || $1::text, '#ef4444', 1) RETURNING "_id"
               ), states AS (
                   INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES (1, $1, 'Identified', '#ef4444', 1, TRUE, FALSE, FALSE),
                          (1, $1, 'Resolved', '#22c55e', 2, FALSE, FALSE, TRUE)
               )
               SELECT status."_id", severity."_id" FROM status, severity"##,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?;
        let criteria = json!({
            "id": "used-up",
            "name": "Used up",
            "filterCondition": "All",
            "filters": [filter],
            "createAlerts": true,
            "alerts": [{
                "id": "alert",
                "title": "Used up",
                "description": "",
                "alertSeverityId": severity,
                "autoResolveAlert": true,
            }],
        });
        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "defaultMonitorStatusId": status,
                "monitorStepsInstanceArray": [{ "_type": "MonitorStep", "value": {
                    "id": "step",
                    name: step,
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [
                            { "_type": "MonitorCriteriaInstance", "value": criteria },
                        ] },
                    },
                } }],
            },
        });
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "monitorSteps")
               VALUES (1, $1, 'Watch', 'watch-' || $1::text, $4, $2, $3) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(status)
        .bind(steps)
        .bind(kind)
        .fetch_one(&self.pool)
        .await?)
    }
}

/// A person who may do everything in an installation's project, signed in.
struct Person {
    cookie: String,
    project: String,
}

impl Person {
    async fn of(installation: &Installation) -> TestResult<Self> {
        let settings = settings(installation.database.database());
        let env = installation.services.env(&settings);
        Ok(Self {
            cookie: master_admin_cookie(&installation.pool, &env).await?,
            project: installation.project.to_string(),
        })
    }

    fn headers(&self) -> [(&str, &str); 3] {
        [
            ("host", "oneuptime.example.com"),
            ("cookie", &self.cookie),
            ("tenantid", &self.project),
        ]
    }
}

/// Runs the job `name` of ou-telemetry-jobs as a worker does.
async fn run_job(composition: &Composition, name: &'static str) -> TestResult {
    let deps = workers::executor_deps(composition, false);
    let mut executors = DomainExecutorRegistry::ported_only();
    ou_telemetry_jobs::register_executors(&mut executors, &deps);
    let spec = find_job_spec(name, false).ok_or("the job is in the catalog")?;
    let deadline = JobDeadline::new(Some(Utc::now() + TimeDelta::minutes(5)));
    let context = WorkerJobContext::new(name, spec.queue, json!({}), deadline);
    executors.resolve(spec).execute(spec, &context).await?;
    Ok(())
}

/// Judges a monitor on telemetry as a worker does.
async fn judge(composition: &Composition, monitor: Uuid) -> TestResult {
    let pool = composition.datastores.postgres.clone();
    let records = MonitorRecords::new(
        pool.clone(),
        composition.database.service(),
        &composition.env,
    );
    let evaluator = PgMonitorEvaluator::new(
        pool.clone(),
        Arc::new(NoStatuses),
        records,
        Arc::new(LocalCacheBackend::new(100)),
    );
    let clickhouse = composition.datastores.clickhouse.clone();
    TelemetryMonitorEvaluator::new(pool, clickhouse, evaluator)
        .evaluate_monitor(monitor, Utc::now())
        .await?;
    Ok(())
}

/// An hour of a Kubernetes cluster's costs that its agent sends again, and once more after a
/// restart, is counted once in the costs and in their metrics, which can be picked for a chart or
/// a monitor (#17140).
#[test]
fn a_clusters_hour_sent_three_times_costs_what_it_cost() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = ["KubernetesCostAllocationV1", "MetricItemV3"];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let ends = Utc::now().duration_trunc(TimeDelta::hours(1))?;
        let [begins, ends] = [ends - TimeDelta::hours(1), ends]
            .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true));
        for shipment in ["s1", "s1", "s2"] {
            let report = json!({
                "clusterName": "prod-eu",
                "currency": "EUR",
                "shipmentId": shipment,
                "shipmentChunk": 0,
                "allocations": [
                    { "windowStart": begins, "windowEnd": ends, "namespace": "shop", "podName": "web-0", "cpuCost": 1.0, "ramCost": 0.5, "totalCost": 1.5, "totalEfficiency": 0.4 },
                    { "windowStart": begins, "windowEnd": ends, "namespace": "__idle__", "totalCost": 0.5 },
                ],
            });
            let key = [("x-oneuptime-token", installation.key.as_str())];
            installation
                .post("/kubernetes-cost/ingest", &key, &report)
                .await?;
        }
        let costs =
            "SELECT namespace, totalCost FROM KubernetesCostAllocationV1 ORDER BY namespace";
        assert_eq!(
            rows_once(&installation.clickhouse, costs, 2).await?,
            [
                json!({ "namespace": "__idle__", "totalCost": 0.5 }),
                json!({ "namespace": "shop", "totalCost": 1.5 }),
            ]
        );
        let metrics =
            "SELECT name, toString(round(value, 6)) AS value FROM MetricItemV3 ORDER BY name";
        let named = |name: &str| format!("oneuptime.kubernetes.cost.{name}");
        let points = [
            ("efficiency", "40"),
            ("idle", "0.5"),
            ("total", "2"),
            ("workload", "1.5"),
        ];
        assert_eq!(
            rows_once(&installation.clickhouse, metrics, 4).await?,
            points.map(|(name, value)| json!({ "name": named(name), "value": value }))
        );
        assert_eq!(
            installation.texts("MetricType", "name").await?,
            points.map(|(name, _)| named(name))
        );
        Ok(())
    })
}

/// The logs an AWS account streams are on the pages of the function, the database and the
/// environment they come from, which are in the inventory from then on (#17017).
#[test]
fn an_aws_accounts_streamed_logs_are_on_the_pages_of_what_wrote_them() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(installation) = Installation::with(&["LogItemV3"]).await? else {
            return Ok(());
        };
        let connection = Uuid::new_v4();
        let key = format!("oucs_{connection}_{}", "12".repeat(32));
        let hashes = json!({ "current": {
            "hash": hex::encode(Sha256::digest(key.as_bytes())),
            "createdAt": "2026-06-01T00:00:00.000Z",
        } });
        sqlx::query(
            r#"INSERT INTO "CloudConnection"
               ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled", "streamKeyHashes", "streamKeyCreatedAt")
               VALUES ($1, 1, $2, 'Production', 'aws', '{}', true, $3, now())"#,
        )
        .bind(connection)
        .bind(installation.project)
        .bind(&hashes)
        .execute(&installation.pool)
        .await?;
        let records: Vec<Value> = [
            ("/aws/lambda/checkout", r#"{"level":"warn","message":"slow"}"#),
            ("/aws/rds/instance/orders/error", "disk is nearly full"),
            ("/ecs/web", "started"),
        ]
        .iter()
        .map(|(group, line)| {
            let document = json!({
                "messageType": "DATA_MESSAGE",
                "owner": "123456789012",
                "logGroup": group,
                "logStream": "s-1",
                "logEvents": [{ "id": "e-1", "timestamp": Utc::now().timestamp_millis(), "message": line }],
            });
            json!({ "data": BASE64_STD.encode(document.to_string()) })
        })
        .collect();
        let headers = [
            ("x-amz-firehose-access-key", key.as_str()),
            ("x-amz-firehose-request-id", "logs-1"),
            (
                "x-amz-firehose-source-arn",
                "arn:aws:firehose:us-east-1:123456789012:deliverystream/logs",
            ),
        ];
        let delivery = json!({ "requestId": "logs-1", "records": records });
        installation
            .post("/aws-firehose/v1/logs", &headers, &delivery)
            .await?;

        // What each page's Logs tab asks for.
        let all = "SELECT body FROM LogItemV3 ORDER BY body";
        assert_eq!(rows_once(&installation.clickhouse, all, 3).await?.len(), 3);
        let arn = "arn:aws:lambda:us-east-1:123456789012:function:checkout";
        let database = "arn:aws:rds:us-east-1:123456789012:db:orders";
        let slow = r#"{"level":"warn","message":"slow"}"#;
        for (filter, line, level) in [
            ("resource.faas.name = checkout".to_string(), slow, "Warning"),
            (
                format!("resource.cloud.resource_id = {arn}"),
                slow,
                "Warning",
            ),
            (
                format!("resource.cloud.resource_id = {database}"),
                "disk is nearly full",
                "Unspecified",
            ),
            (
                "resource.cloud.platform = aws_ecs".to_string(),
                "started",
                "Unspecified",
            ),
        ] {
            let (name, value) = filter.split_once(" = ").ok_or("a filter")?;
            let logs = format!(
                "SELECT body, severityText FROM LogItemV3 WHERE attributes['{name}'] = '{value}' \
                 AND attributes['resource.cloud.account.id'] = '123456789012' AND attributes['resource.cloud.region'] = 'us-east-1'"
            );
            assert_eq!(
                rows_once(&installation.clickhouse, &logs, 1).await?,
                [json!({ "body": line, "severityText": level })],
                "{filter}"
            );
        }
        assert_eq!(
            installation.texts("ServerlessFunction", "name").await?,
            ["checkout"]
        );
        assert_eq!(
            installation.texts("CloudResource", "name").await?,
            ["AWS ECS \u{b7} us-east-1 \u{b7} 123456789012"]
        );
        Ok(())
    })
}

/// The logs a Google Cloud project streams are on the pages of the database and the function they
/// come from. An audit log's entry among them is one security event, found in the logs and read
/// through "Cloud audit logs" (#17446).
#[test]
fn a_google_cloud_projects_streamed_logs_are_on_the_pages_of_what_wrote_them() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = [
            "LogItemV3",
            "SecurityEventItemV1",
            "ThreatIntelIndicatorItemV1",
        ];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let clickhouse = &installation.clickhouse;
        let composition = installation.workers().await?;
        // Google alone can sign a push: this route knows one, before the server's own log pipeline.
        let connection = Uuid::new_v4();
        let pusher = "push@acme.iam.gserviceaccount.com";
        let (state, keys, _, _, google) = TelemetryState::in_memory();
        keys.upsert_cloud_stream(CloudStreamConnection::gcp(
            connection.to_string(),
            installation.project.to_string(),
            "key",
            pusher,
        ));
        let claims = OidcClaims {
            audience: "key".to_string(),
            email: pusher.to_string(),
        };
        google.register_token("a-push", claims);
        let pipeline = build_otlp_runtime_for_composition(&composition, &signing_key())?.service;
        let routes = ou_ingest::secondary::router(state.with_otlp_service(Arc::clone(&pipeline)));

        let now = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        let entry = |log: &str, (kind, label): (&str, &str), payload: &str, said: Value| {
            let (label, name) = label.split_once('=').unwrap_or_default();
            json!({
                "logName": format!("projects/acme/logs/{log}"),
                "insertId": "i-1",
                "timestamp": now,
                "severity": "NOTICE",
                "resource": {
                    "type": kind,
                    "labels": { "project_id": "acme", "region": "us-central1", label: name },
                },
                payload: said,
            })
        };
        let database = ("cloudsql_database", "database_id=acme:orders");
        let deleted = json!({
            "@type": "type.googleapis.com/google.cloud.audit.AuditLog",
            "serviceName": "cloudsql.googleapis.com",
            "methodName": "cloudsql.instances.delete",
            "authenticationInfo": { "principalEmail": "jo@example.com" },
        });
        let audited = entry(
            "cloudaudit.googleapis.com%2Factivity",
            database,
            "protoPayload",
            deleted,
        );
        let line = entry(
            "cloudsql.googleapis.com%2Fpostgres.log",
            database,
            "textPayload",
            json!("disk is nearly full"),
        );
        let function = entry(
            "cloudfunctions.googleapis.com%2Fcloud-functions",
            ("cloud_function", "function_name=checkout"),
            "jsonPayload",
            json!({ "message": "slow", "ms": 912 }),
        );
        for (id, entry) in [("1", &audited), ("2", &line), ("3", &function)] {
            let push = json!({
                "message": {
                    "data": BASE64_STD.encode(entry.to_string()),
                    "messageId": id,
                    "message_id": id,
                    "publishTime": now,
                    "publish_time": now,
                },
                "subscription": "projects/acme/subscriptions/oneuptime",
            });
            let signed = [("authorization", "Bearer a-push")];
            let answer = post_json(&routes, "/gcp-pubsub/v1/logs", &push, &signed).await?;
            assert_eq!(answer.status, StatusCode::NO_CONTENT, "{}", answer.body);
        }
        pipeline.wal_writer.flush_and_drain(clickhouse).await?;

        // What each page's Logs tab asks for.
        let instance = "//cloudsql.googleapis.com/projects/acme/instances/orders";
        let audited_text = audited.to_string();
        for (name, value, lines) in [
            (
                "cloud.resource_id",
                instance,
                vec!["disk is nearly full", audited_text.as_str()],
            ),
            ("faas.name", "checkout", vec!["slow"]),
        ] {
            let logs = format!(
                "SELECT body, severityText FROM LogItemV3 WHERE attributes['resource.{name}'] = '{value}' \
                 AND attributes['resource.cloud.account.id'] = 'acme' AND attributes['resource.cloud.region'] = 'us-central1' ORDER BY body"
            );
            let asked: Vec<Value> = lines
                .iter()
                .map(|line| json!({ "body": line, "severityText": "Information" }))
                .collect();
            let read = rows_once(clickhouse, &logs, asked.len()).await?;
            assert_eq!(read, asked, "{name}");
        }
        assert_eq!(
            installation.texts("ServerlessFunction", "name").await?,
            ["checkout"]
        );

        // The logs are looked through some seconds after they arrived.
        let settled =
            "ALTER TABLE LogItemV3Local UPDATE createdAt = createdAt - INTERVAL 1 MINUTE \
                       WHERE 1 SETTINGS mutations_sync = 1";
        clickhouse.execute(settled).await?;
        let since = Utc::now() - TimeDelta::minutes(4);
        sqlx::query(
            r#"INSERT INTO "SecurityLogSource" ("version", "projectId", "isEnabled", "cursor")
               VALUES (1, $1, TRUE, $2)"#,
        )
        .bind(installation.project)
        .bind(since.to_rfc3339_opts(SecondsFormat::Millis, true))
        .execute(&installation.pool)
        .await?;
        let deps = workers::executor_deps(&composition, false);
        let found = scan_logs_for_security_events(&deps, Duration::from_secs(60)).await?;
        assert_eq!(found.events_found, 1, "{found:?}");
        let events = "SELECT eventUid AS id, principalUser AS user, \
                      attributes['resource.labels.database_id'] AS database FROM SecurityEventItemV1";
        let event =
            json!({ "id": "gcp-audit:i-1", "user": "jo@example.com", "database": "acme:orders" });
        let stored = rows_once(clickhouse, events, 1).await?;
        assert_eq!(stored, std::slice::from_ref(&event));
        let read = StoreAuditRecords {
            project_id: installation.project,
            provider: "gcp".to_string(),
            connection_id: Some(connection),
            source_id: Uuid::new_v4(),
            records: vec![CloudAuditRecord {
                account_id: "acme".to_string(),
                record: audited,
            }],
            now: Utc::now(),
        };
        let read = PlatformCloudAuditSink::new(deps).store(read).await?;
        assert_eq!((read.records_read, read.events_found), (1, 0));
        assert_eq!(rows_once(clickhouse, events, 1).await?, [event]);
        Ok(())
    })
}

/// An error Sentry's Python SDK sends three times is one error seen three times: the one that
/// was raised, not its cause too. It is unhandled, which a monitor on such errors alerts of, and
/// has the user it happened to (#16959).
#[test]
fn an_error_from_sentrys_sdk_is_one_unhandled_error_of_its_user() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = ["SpanItemV3", "ExceptionItemV3", "MonitorLogV4"];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let unhandled = json!({ "unhandledOnly": true, "lastXSecondsOfExceptions": 300 });
        let monitor = installation
            .monitor(
                "Exceptions",
                ("exceptionMonitor", unhandled),
                json!({ "checkOn": "Exception Count", "filterType": "Greater Than", "value": 2 }),
            )
            .await?;
        let frame = |file: &str, function: &str, is_own: bool| json!({ "filename": file, "abs_path": format!("/srv/{file}"), "function": function, "lineno": 42, "in_app": is_own });
        let event = json!({
            "event_id": "9ec79c33ec9942ab8353589fcb2e04dc",
            "timestamp": Utc::now().timestamp_millis() as f64 / 1000.0,
            "platform": "python",
            "level": "error",
            "transaction": "/pay",
            "environment": "production",
            "release": "shop@1.4.2",
            "user": { "id": "42" },
            "exception": { "values": [
                { "type": "ValueError", "value": "over the limit", "stacktrace": { "frames": [frame("shop/limits.py", "check", true)] } },
                {
                    "type": "CardDeclined",
                    "module": "shop.errors",
                    "value": "card declined",
                    "mechanism": { "type": "django", "handled": false },
                    "stacktrace": { "frames": [frame("django/core/handlers/base.py", "get_response", false), frame("shop/pay.py", "charge", true)] },
                },
            ] },
        });
        for _ in 0..3 {
            let envelope = format!("{{}}\n{{\"type\":\"event\"}}\n{event}\n");
            let request = Request::builder()
                .method(Method::POST)
                .uri("/sentry/api/1/envelope/")
                .header(
                    "x-sentry-auth",
                    format!("Sentry sentry_version=7, sentry_key={}", installation.key),
                )
                .body(Body::from(envelope))?;
            let answer = send(&installation.server.router, request).await?;
            assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        }
        let errors =
            "SELECT exceptionType AS type, escaped, userId, count() AS seen FROM ExceptionItemV3 \
                      GROUP BY type, escaped, userId HAVING seen >= 3";
        assert_eq!(
            rows_once(&installation.clickhouse, errors, 1).await?,
            [
                json!({ "type": "shop.errors.CardDeclined", "escaped": true, "userId": "42", "seen": 3 })
            ]
        );
        let seen: Vec<(String, i32)> = sqlx::query_as(
            r#"SELECT "exceptionType", "occuranceCount" FROM "TelemetryException" WHERE "projectId" = $1"#,
        )
        .bind(installation.project)
        .fetch_all(&installation.pool)
        .await?;
        assert_eq!(seen, [("shop.errors.CardDeclined".to_string(), 3)]);
        judge(&installation.workers().await?, monitor).await?;
        assert_eq!(installation.texts("Alert", "title").await?, ["Used up"]);
        Ok(())
    })
}

/// What the Datadog Agent and a Datadog tracer send is of its host, service and environment, and
/// a log leads to the trace it was written in, whichever way it names it (#16955, #16957, #16958).
#[test]
fn what_datadogs_agent_sends_is_of_its_host_its_service_and_its_trace() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = [
            "SpanItemV3",
            "ExceptionItemV3",
            "LogItemV3",
            "MetricItemV3",
            "MonitorLogV4",
        ];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let key = [("dd-api-key", installation.key.as_str())];
        let on_production = json!({ "environments": ["prod"], "lastXSecondsOfExceptions": 300 });
        let monitor = installation
            .monitor(
                "Exceptions",
                ("exceptionMonitor", on_production),
                json!({ "checkOn": "Exception Count", "filterType": "Greater Than", "value": 0 }),
            )
            .await?;

        // A gauge of the Agent's: its host and its service are in the inventory from then on.
        let now = Utc::now();
        let series = json!({ "series": [{
            "metric": "system.cpu.user",
            "type": 3,
            "points": [{ "timestamp": now.timestamp(), "value": 12.5 }],
            "resources": [{ "type": "host", "name": "agent-host" }],
            "tags": ["env:prod", "service:agent-svc", "version:2.0"],
        }] });
        installation
            .post("/datadog/api/v2/series", &key, &series)
            .await?;
        let points = "SELECT attributes['resource.host.name'] AS host, attributes['resource.service.name'] AS service FROM MetricItemV3 WHERE name = 'system.cpu.user'";
        assert_eq!(
            rows_once(&installation.clickhouse, points, 1).await?,
            [json!({ "host": "agent-host", "service": "agent-svc" })]
        );
        assert_eq!(
            installation.texts("Host", "hostIdentifier").await?,
            ["agent-host"]
        );
        assert_eq!(installation.texts("Service", "name").await?, ["agent-svc"]);

        // Two traces of a tracer: the first with an id of 128 bits, whose high half only its first
        // span names; and a failure in it.
        let span = |trace: u64, id: u64, parent: u64, meta: Value, failed: i32| {
            json!({
                "trace_id": trace, "span_id": id, "parent_id": parent, "service": "shop", "name": "pay",
                "resource": "Pay.charge", "type": "web", "start": now.timestamp_nanos_opt(), "duration": 5_000_000,
                "error": failed, "meta": meta, "metrics": {},
            })
        };
        let about = json!({ "env": "prod", "version": "1.4.2", "_dd.p.tid": "640cfd8d00000000" });
        let failure = json!({ "env": "prod", "version": "1.4.2", "error.type": "CardDeclined", "error.message": "card declined" });
        let traces = json!([
            [span(7001, 1, 0, about, 0), span(7001, 2, 1, failure, 1)],
            [span(
                1_234_567_890_123_456_789,
                3,
                0,
                json!({ "env": "prod" }),
                0
            )],
        ]);
        installation
            .post("/datadog/v0.4/traces", &key, &traces)
            .await?;
        let spans = "SELECT traceId, count() AS spans FROM SpanItemV3 GROUP BY traceId HAVING spans = if(startsWith(traceId, '64'), 2, 1) ORDER BY traceId";
        let [whole, half] = [
            "640cfd8d000000000000000000001b59",
            "0000000000000000112210f47de98115",
        ];
        assert_eq!(
            rows_once(&installation.clickhouse, spans, 2).await?,
            [
                json!({ "traceId": half, "spans": 1 }),
                json!({ "traceId": whole, "spans": 2 })
            ]
        );
        let errors = "SELECT traceId, environment, release FROM ExceptionItemV3";
        assert_eq!(
            rows_once(&installation.clickhouse, errors, 1).await?,
            [json!({ "traceId": whole, "environment": "prod", "release": "1.4.2" })]
        );
        judge(&installation.workers().await?, monitor).await?;
        assert_eq!(installation.texts("Alert", "title").await?, ["Used up"]);

        // A log names its trace in 32 hex digits or, as older tracers do, by its lower half in
        // decimal.
        let logs = json!([
            { "message": "declined", "service": "shop", "dd.trace_id": whole, "dd.span_id": "2" },
            { "message": "paid", "service": "shop", "dd": { "trace_id": "1234567890123456789", "span_id": "3" } },
        ]);
        installation
            .post("/datadog/api/v2/logs", &key, &logs)
            .await?;
        let linked = "SELECT body, traceId FROM LogItemV3 ORDER BY body";
        assert_eq!(
            rows_once(&installation.clickhouse, linked, 2).await?,
            [
                json!({ "body": "declined", "traceId": whole }),
                json!({ "body": "paid", "traceId": half })
            ]
        );
        Ok(())
    })
}

/// The time in `column` of the application's row, once there is one.
async fn time_once(pool: &PgPool, application: Uuid, column: &str) -> TestResult<DateTime<Utc>> {
    let sql = format!(r#"SELECT "{column}" FROM "RumApplication" WHERE "_id" = $1"#);
    let started = std::time::Instant::now();
    loop {
        let time: Option<DateTime<Utc>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(application)
            .fetch_one(pool)
            .await?;
        match time {
            Some(time) => return Ok(time),
            None if started.elapsed() > LIMIT => return Err(format!("no {column}").into()),
            None => tokio::time::sleep(std::time::Duration::from_millis(50)).await,
        }
    }
}

/// An application added under this server that records has the metrics of its budgets, and a
/// monitor on them opens its alert once one is used up. The application says when it last
/// recorded, and since when its recordings are refused (#17216). What the server knows of a
/// session under way is in the cache that all servers share (#17814). The application's events and
/// its own numbers go on, from open pages and from those that open then (#20653).
#[test]
fn a_used_up_replay_budget_opens_the_alert_it_is_watched_with() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = [
            "RumSessionV1",
            "RumSessionChunkV1",
            "RumProductAnalyticsEventV1",
            "MetricItemV3",
            "MonitorLogV4",
        ];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let started = Utc::now() - TimeDelta::seconds(1);
        let application: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "RumApplication" (version, "projectId", name, slug, "appIdentifier", "isSessionReplayEnabled", "sessionReplayMonthlyBudgetInGB", "isProductAnalyticsEnabled")
               VALUES (1, $1, 'shop', 'shop-' || $1::text, 'shop', TRUE, 1, TRUE) RETURNING "_id""#,
        )
        .bind(installation.project)
        .fetch_one(&installation.pool)
        .await?;
        let chunk_body = |index: u32| {
            let envelope = json!({
                "v": 1, "appIdentifier": "shop", "sessionId": "s-1", "tabId": "t",
                "chunkIndex": index, "payloadEncoding": "identity", "payloadBytes": 2,
                "consentState": "Granted",
            });
            format!("{envelope}\n[]")
        };
        let first_frame_bytes = i64::try_from(chunk_body(0).len())?;
        let record = |index: u32| {
            let request = Request::builder()
                .method(Method::POST)
                .uri("/telemetry/session-replay/v1/chunk")
                .header("x-oneuptime-token", &installation.key)
                .header("x-oneuptime-app-identifier", "shop")
                .body(Body::from(chunk_body(index)));
            let router = &installation.server.router;
            async move { send(router, request?).await }
        };
        assert_eq!(record(0).await?.status, StatusCode::ACCEPTED);
        let recorded = "sessionReplayLastChunkReceivedAt";
        let recorded = time_once(&installation.pool, application, recorded).await?;
        assert!(recorded > started, "{recorded} {started}");

        // The alert the application's Alerts page offers.
        let monitor = installation
            .monitor(
                "Metrics",
                ("metricMonitor", json!({
                    "telemetryServiceIds": [application],
                    "rollingTime": "Past 15 Minutes",
                    "metricViewConfig": {
                        "queryConfigs": [{
                            "metricAliasData": { "metricVariable": "used", "legendUnit": "%" },
                            "metricQueryData": { "filterData": {
                                "metricName": "oneuptime.rum.session.replay.budget.project.daily.used.percent",
                                "attributes": {},
                                "aggegationType": "Max",
                            } },
                        }],
                        "formulaConfigs": [],
                    },
                })),
                json!({
                    "checkOn": "Metric Value",
                    "filterType": "Greater Than Or Equal To",
                    "value": 100,
                    "metricMonitorOptions": {
                        "metricAlias": "used",
                        "metricAggregationType": "Maximum Value",
                        "thresholdUnit": "%",
                    },
                }),
            )
            .await?;
        let workers = installation.workers().await?;
        let budgets = PUBLISH_SESSION_REPLAY_BUDGET_METRICS;
        let points = "SELECT name, toString(toFloat64(max(value))) AS used FROM MetricItemV3 GROUP BY name ORDER BY name";
        run_job(&workers, budgets).await?;
        rows_once(&installation.clickhouse, points, 4).await?;
        judge(&workers, monitor).await?;
        assert!(installation.texts("Alert", "title").await?.is_empty());

        // The rest of the day's million bytes, and 1.2 GB in the month.
        let valkey = workers.datastores.cache.as_ref().ok_or("a Valkey")?;
        let counters = ValkeyReplay::new(valkey.client().clone());
        let project = installation.project.to_string();
        let session = format!("replay:session-carry:{project}:{application}:s-1");
        assert!(valkey.get(&session).await?.is_some());
        let day = daily_project_byte_key(&project, Utc::now());
        let month = monthly_application_byte_key(&project, &application.to_string(), Utc::now());
        let initial_bytes = first_frame_bytes.to_string();
        assert_eq!(
            valkey.get(&day).await?.as_deref(),
            Some(initial_bytes.as_str())
        );
        assert_eq!(
            valkey.get(&month).await?.as_deref(),
            Some(initial_bytes.as_str())
        );
        for (counter, bytes) in [
            (&day, 1_000_000 - first_frame_bytes),
            (&month, 1_288_490_189 - first_frame_bytes),
        ] {
            counters.increment(counter, bytes, 600).await?;
        }
        run_job(&workers, budgets).await?;
        let of = |name: &str| format!("oneuptime.rum.session.replay.budget.{name}");
        let used = [
            ("application.monthly.used.bytes", "1288490189"),
            ("application.monthly.used.percent", "120"),
            ("project.daily.used.bytes", "1000000"),
            ("project.daily.used.percent", "100"),
        ]
        .map(|(name, used)| json!({ "name": of(name), "used": used }));
        assert_eq!(rows_once(&installation.clickhouse, points, 4).await?, used);
        judge(&workers, monitor).await?;
        assert_eq!(installation.texts("Alert", "title").await?, ["Used up"]);

        let refused = record(1).await?;
        assert_eq!(refused.status, StatusCode::NO_CONTENT);
        assert_eq!(
            refused.header("x-oneuptime-replay-reason"),
            "budget-exhausted"
        );
        let refused = "sessionReplayBudgetExceededAt";
        let refused = time_once(&installation.pool, application, refused).await?;
        assert!(refused >= recorded, "{refused} {recorded}");

        let page = Page {
            installation: &installation,
            application: "shop",
        };
        for (counter, detail, reason) in [
            (&day, "project-daily-budget-exhausted", "budget-exhausted"),
            (
                &month,
                "app-monthly-budget-exhausted",
                "app-monthly-budget-exhausted",
            ),
        ] {
            assert_eq!(page.opens().await?.as_deref(), Some(detail));
            assert_eq!(page.goes_on().await?, [Some(reason.to_string()), None]);
            counters.delete(counter).await?;
        }
        assert_eq!(page.opens().await?, None);
        assert_eq!(page.goes_on().await?, [None, None]);
        for (stored, rows) in [
            ("chunkIndex FROM RumSessionChunkV1", 2),
            ("kind FROM RumProductAnalyticsEventV1", 3),
            ("name FROM MetricItemV3 WHERE name = 'cart.value'", 3),
        ] {
            let stored = format!("SELECT {stored}");
            let stored = rows_once(&installation.clickhouse, &stored, rows).await?;
            assert_eq!(stored.len(), rows, "{stored:?}");
        }
        Ok(())
    })
}

/// An open page of a mobile app, as its recorder speaks for it: a website's recorder is a file that
/// the server has to be built with.
struct Page<'a> {
    installation: &'a Installation,
    application: &'static str,
}

impl Page<'_> {
    fn recorder(&self) -> [(&str, &str); 4] {
        [
            ("x-oneuptime-token", &self.installation.key),
            ("x-oneuptime-app-identifier", self.application),
            ("x-oneuptime-replay-recorder-kind", "rn-view-tree"),
            ("x-oneuptime-mobile-app-identifier", "com.example.shop"),
        ]
    }

    /// Why the next page that opens is not recorded; nothing when it is. Its recorder runs all the
    /// same when the page still sends its events.
    async fn opens(&self) -> TestResult<Option<String>> {
        let path = "/telemetry/session-replay/v1/config";
        let answer = get(&self.installation.server.router, path, &self.recorder()).await?;
        let config = answer.json()?;
        let detail = |field: &str| config[field].as_str().map(str::to_string);
        let off = detail("disabledDetail");
        assert_eq!(config["enabled"], off.is_none(), "{config}");
        let reason = off.or_else(|| detail("sessionReplayDisabledDetail"));
        assert_eq!(
            config["samplePercentage"] == 0,
            reason.is_some(),
            "{config}"
        );
        Ok(reason)
    }

    /// Why this page stops, as its recording is told and as its events are; nothing when the
    /// server keeps both.
    async fn goes_on(&self) -> TestResult<[Option<String>; 2]> {
        let id = || Uuid::new_v4().simple().to_string();
        let session = id();
        let piece = json!({
            "v": 1, "appIdentifier": self.application, "sessionId": session, "tabId": "t",
            "chunkIndex": 0, "payloadEncoding": "identity", "payloadBytes": 2,
            "consentState": "Granted", "recorderKind": "rn-view-tree",
        });
        let now = Utc::now().timestamp_millis();
        let events = json!({
            "v": 1, "batchId": id(), "sessionId": session, "consentState": "Granted",
            "sentAt": now, "events": [{ "kind": "session", "at": now }],
            "metrics": [{ "name": "cart.value", "value": 42.5, "at": now }],
        });
        let sent = [
            ("chunk", format!("{piece}\n[]")),
            ("events", events.to_string()),
        ];
        let mut stops = [None, None];
        for ((kind, body), stops) in sent.into_iter().zip(&mut stops) {
            let path = format!("/telemetry/session-replay/v1/{kind}");
            let mut request = request(Method::POST, &path, &self.recorder())?;
            *request.body_mut() = Body::from(body);
            let answer = send(&self.installation.server.router, request).await?;
            *stops = match answer.status {
                StatusCode::ACCEPTED => None,
                StatusCode::NO_CONTENT => {
                    Some(answer.header("x-oneuptime-replay-reason").to_string())
                }
                status => return Err(format!("{kind}: {status} {}", answer.body).into()),
            };
        }
        Ok(stops)
    }
}

/// Whoever switches Session Replay off for an application, or deletes it, ends what the open
/// pages of that one send: the project's other applications are recorded and counted as before.
/// The project's own switch ends them all. A page is told which switch it was, and what is
/// switched on again is recorded at once (#20649).
#[test]
fn a_replay_switch_stops_the_pages_it_is_for_and_no_others() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let tables = [
            "RumSessionV1",
            "RumSessionChunkV1",
            "RumProductAnalyticsEventV1",
            "MetricItemV3",
        ];
        let Some(installation) = Installation::with(&tables).await? else {
            return Ok(());
        };
        let person = Person::of(&installation).await?;
        let [shop, office] = ["shop", "office"].map(|application| Page {
            installation: &installation,
            application,
        });
        // The first page that opens adds its application.
        for page in [&shop, &office] {
            assert_eq!(page.opens().await?, None);
            assert_eq!(page.goes_on().await?, [None, None]);
        }
        let mut kept = 2;

        let id: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "RumApplication" WHERE "projectId" = $1 AND "appIdentifier" = 'office'"#,
        )
        .bind(installation.project)
        .fetch_one(&installation.pool)
        .await?;
        let of_office = (format!("rum-application/{id}"), "isSessionReplayEnabled");
        let id = installation.project;
        let of_project = (format!("project/{id}"), "isSessionReplayAllowed");
        let (itself, its_project) = ("application-not-enabled", "project-not-allowed");
        for ((path, switch), is_on, in_shop, in_office) in [
            (&of_office, false, None, Some(itself)),
            (&of_office, true, None, None),
            (&of_project, false, Some(its_project), Some(its_project)),
            (&of_project, true, None, None),
        ] {
            let path = format!("/api/{path}/update-item");
            let change = json!({ "data": { *switch: is_on } });
            installation.post(&path, &person.headers(), &change).await?;
            for (page, reason) in [(&shop, in_shop), (&office, in_office)] {
                let reason = reason.map(str::to_string);
                let both = [reason.clone(), reason.clone()];
                let of = page.application;
                assert_eq!(page.goes_on().await?, both, "{of}: {change}");
                assert_eq!(page.opens().await?, reason, "{of}: {change}");
                kept += usize::from(reason.is_none());
            }
        }

        let path = format!("/api/{}/delete-item", of_office.0);
        installation
            .post(&path, &person.headers(), &json!({}))
            .await?;
        let gone = ["application-unknown"; 2].map(|reason| Some(reason.to_string()));
        assert_eq!(office.goes_on().await?, gone);
        // The next page that opens adds it anew.
        assert_eq!(office.opens().await?, None);
        for page in [&shop, &office] {
            assert_eq!(page.goes_on().await?, [None, None]);
        }
        kept += 2;

        for table in ["RumSessionChunkV1", "RumProductAnalyticsEventV1"] {
            let stored = format!("SELECT sessionId FROM {table}");
            let stored = rows_once(&installation.clickhouse, &stored, kept).await?;
            assert_eq!(stored.len(), kept, "{table}");
        }
        Ok(())
    })
}

/// An Android device of an installation, and a person who asks for its logs.
struct Device<'a> {
    installation: &'a Installation,
    host: Uuid,
    person: Person,
}

impl<'a> Device<'a> {
    async fn of(installation: &'a Installation) -> TestResult<Self> {
        let host = sqlx::query_scalar(
            r#"INSERT INTO "Host" (version, "projectId", name, slug, "hostIdentifier", "osType")
               VALUES (1, $1, 'Kiosk 2', 'kiosk-' || $1::text, 'store-0412-kiosk-02', 'android') RETURNING "_id""#,
        )
        .bind(installation.project)
        .fetch_one(&installation.pool)
        .await?;
        Ok(Self {
            installation,
            host,
            person: Person::of(installation).await?,
        })
    }

    /// The id of a session the person asks for.
    async fn asked(&self) -> TestResult<Uuid> {
        let session = json!({ "data": {
            "hostId": self.host,
            "durationMinutes": 30,
            "minimumLevel": "debug",
            "note": "Why does the printer app stop?",
        } });
        let router = &self.installation.server.router;
        let asked = post_json(
            router,
            "/api/host-log-session",
            &session,
            &self.person.headers(),
        )
        .await?;
        assert_eq!(asked.status, StatusCode::OK, "{}", asked.body);
        let id = asked.json()?["_id"].as_str().ok_or("no id")?.parse()?;
        Ok(id)
    }

    /// What the agent says of `sessions`, in its own words, and the sessions it is told of.
    async fn says(&self, sessions: Value) -> TestResult<Value> {
        let exchange = json!({
            "hostName": "store-0412-kiosk-02",
            "androidApiLevel": 34,
            "agentVersion": "17.0.20",
            "canSendLogs": true,
            "sessions": sessions,
        });
        let path = "/telemetry/android-agent/v1/log-sessions";
        let key = [("x-oneuptime-token", self.installation.key.as_str())];
        let answer = post_json(&self.installation.server.router, path, &exchange, &key).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
        Ok(answer.json()?["sessions"].take())
    }
}

/// A log session moves on as the device's agent says, from the request to its end, and the next
/// can be asked for at once. Its lines are a file for a vendor's support, and a session whose
/// device went quiet says what became of it (#17220).
#[test]
fn a_log_session_moves_on_with_its_device_and_its_lines_are_a_file() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(installation) = Installation::with(&["LogItemV3"]).await? else {
            return Ok(());
        };
        let device = Device::of(&installation).await?;
        let session = device.asked().await?;
        let told = device.says(json!([])).await?;
        for (key, value) in [
            ("id", json!(session)),
            ("status", json!("Requested")),
            ("durationMinutes", json!(30)),
            ("minimumLevel", json!("debug")),
            ("requestedByName", json!("Admin")),
            ("note", json!("Why does the printer app stop?")),
        ] {
            assert_eq!(told[0][key], value, "{told}");
        }
        let begins = Utc::now().duration_trunc(TimeDelta::milliseconds(1))?;
        let [started, ends] = [begins, begins + TimeDelta::minutes(30)]
            .map(|time| time.to_rfc3339_opts(SecondsFormat::Millis, true));
        for report in [
            json!({ "id": session, "status": "AwaitingApproval" }),
            json!({ "id": session, "status": "Starting" }),
            json!({ "id": session, "status": "Collecting", "startedAt": started, "endsAt": ends }),
        ] {
            let told = device.says(json!([report])).await?;
            assert_eq!(told[0]["status"], report["status"], "{told}");
        }

        // The agent sends the session's lines as it sends its other logs.
        let line = |at: TimeDelta, (level, buffer, tag, pid): (u8, &str, &str, u32), body: &str| {
            json!({
                "timeUnixNano": (begins + at).timestamp_nanos_opt().map(|time| time.to_string()),
                "severityNumber": level,
                "body": { "stringValue": body },
                "attributes": [
                    { "key": "android.log.tag", "value": { "stringValue": tag } },
                    { "key": "process.pid", "value": { "intValue": pid.to_string() } },
                    { "key": "thread.id", "value": { "intValue": (pid + 1).to_string() } },
                    { "key": "android.log.buffer", "value": { "stringValue": buffer } },
                    { "key": "oneuptime.agent.log_session.id", "value": { "stringValue": session } },
                ],
            })
        };
        let crash = "FATAL EXCEPTION: main\njava.lang.IllegalStateException: Printer offline";
        let logs = json!({ "resourceLogs": [{
            "resource": { "attributes": [
                { "key": "host.name", "value": { "stringValue": "store-0412-kiosk-02" } },
            ] },
            "scopeLogs": [{ "logRecords": [
                line(TimeDelta::milliseconds(250), (17, "crash", "AndroidRuntime", 4321), crash),
                line(TimeDelta::zero(), (9, "main", "Kiosk", 1201), "Printing"),
            ] }],
        }] });
        let key = [("x-oneuptime-token", installation.key.as_str())];
        installation.post("/otlp/v1/logs", &key, &logs).await?;
        let stored = "SELECT body FROM LogItemV3";
        rows_once(&installation.clickhouse, stored, 2).await?;
        let over = json!([{ "id": session, "status": "Ended", "statusMessage": "Stopped on the device." }]);
        assert_eq!(device.says(over).await?, json!([]));

        let asked_at: DateTime<Utc> =
            sqlx::query_scalar(r#"SELECT "createdAt" FROM "HostLogSession" WHERE "_id" = $1"#)
                .bind(session)
                .fetch_one(&installation.pool)
                .await?;
        let lines = format!("/api/host-log-session/{session}/lines");
        let file = get(
            &installation.server.router,
            &lines,
            &device.person.headers(),
        )
        .await?;
        assert_eq!(file.status, StatusCode::OK, "{}", file.body);
        let printed = begins.format("%m-%d %H:%M:%S%.3f");
        let crashed = (begins + TimeDelta::milliseconds(250)).format("%m-%d %H:%M:%S%.3f");
        let content = [
            format!(
                "--------- OneUptime log session {session} on Kiosk 2, requested by Admin on {}",
                asked_at.format("%Y-%m-%d %H:%M UTC")
            ),
            "--------- Note: Why does the printer app stop?".to_string(),
            "--------- Debug and above, as logcat -v threadtime, times in UTC".to_string(),
            "--------- beginning of main".to_string(),
            format!("{printed}  1201  1202 I Kiosk   : Printing"),
            "--------- beginning of crash".to_string(),
            format!("{crashed}  4321  4322 E AndroidRuntime: FATAL EXCEPTION: main"),
            format!("{crashed}  4321  4322 E AndroidRuntime: java.lang.IllegalStateException: Printer offline"),
            String::new(),
        ]
        .join("\n");
        assert_eq!(
            file.json()?,
            json!({
                "fileName": asked_at.format("Kiosk-2-log-session-%Y-%m-%d-%H-%M.txt").to_string(),
                "content": content,
                "lineCount": 2,
                "isTruncated": false,
            })
        );

        // The next are declined at the device, and more than it can do.
        for (status, message) in [
            ("Declined", "Declined on the device."),
            ("Unavailable", "The agent may not read the log."),
        ] {
            let session = device.asked().await?;
            let report = json!([{ "id": session, "status": status, "statusMessage": message }]);
            assert_eq!(device.says(report).await?, json!([]), "{status}");
        }
        // Then the device goes quiet, however far a session is: the next request ends it.
        for status in ["Requested", "AwaitingApproval", "Collecting"] {
            let session = device.asked().await?;
            sqlx::query(
                r#"UPDATE "HostLogSession" SET status = $2, "expiresAt" = now() - INTERVAL '2 hours',
                   "endsAt" = CASE WHEN $2 = 'Collecting' THEN now() - INTERVAL '1 hour' END
                   WHERE "_id" = $1"#,
            )
            .bind(session)
            .bind(status)
            .execute(&installation.pool)
            .await?;
        }
        device.asked().await?;
        let became: Vec<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT status, "statusMessage" FROM "HostLogSession" ORDER BY "createdAt""#,
        )
        .fetch_all(&installation.pool)
        .await?;
        let silent =
            "The device did not fetch it before it expired. It may be switched off or offline.";
        assert_eq!(
            became,
            [
                ("Ended", Some("Stopped on the device.")),
                ("Declined", Some("Declined on the device.")),
                ("Unavailable", Some("The agent may not read the log.")),
                ("Expired", Some(silent)),
                ("Expired", Some("Nobody at the device allowed it in time.")),
                (
                    "Ended",
                    Some("The device stopped reporting before the session ended.")
                ),
                ("Requested", None),
            ]
            .map(|(status, message)| (status.to_string(), message.map(str::to_string)))
        );
        Ok(())
    })
}
