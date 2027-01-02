//! What an OTLP export counts, once its rows are stored, on a live
//! PostgreSQL, with a Valkey and without one: its project's daily budget at the size it stored,
//! the budgets of the teams that own its services and of the labels on them,
//! and each service's usage in the five-minute counters
//! `TelemetryUsage:PublishTelemetryUsageMetrics` posts (Node's
//! `TelemetryIngestAttribution` and `TelemetryIngestionBudgetBatchMeter`).

use axum::body::Body;
use bytes::Bytes;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper_util::rt::{TokioExecutor, TokioIo};
use ou_cache::testing::each_server_cache;
use ou_cache::{CacheBackend, CacheStructures, LocalCacheBackend};
use ou_db_ch::{IngestBuffer, WalConfig};
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_telemetry::auth::{
    BudgetRefusalKind, BudgetSignal, InMemoryKeyStore, InMemoryQueueShedder, InMemoryRpmLimiter,
    IngestionBudgetGate, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch, HEADER_ONEUPTIME_TOKEN,
};
use ou_telemetry::billable::estimate_row_bytes;
use ou_telemetry::budget_gate::{
    budget_active_set_key, budget_day_key, budget_rate_key, compute_budget_day, PgValkeyBudgetGate,
};
use ou_telemetry::ingest_attribution::counter::{
    delete_usage, list_usage_projects, read_usage, usage_bucket_id, UsageEntry,
};
use ou_telemetry::ingest_attribution::settings::read_project_budgets;
use ou_telemetry::otlp_codec::{
    encode_logs_protobuf, AnyValue, KeyValue, OtlpLogRecord, OtlpLogsRequest, OtlpResource,
    ResourceLogs, ScopeLogs,
};
use ou_telemetry::otlp_grpc::{encode_grpc_frame, spawn_otlp_grpc_server, GRPC_PATH_LOGS};
use ou_telemetry::otlp_http::{
    build_otlp_http_router, InMemoryPipelineConfigProvider, OtlpIngestService,
};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::team_label_budget::TeamLabelBudgetHooks;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

async fn insert(
    pool: &PgPool,
    table: &str,
    columns: &[(&str, String)],
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let names: Vec<String> = columns
        .iter()
        .map(|(name, _)| format!(r#""{name}""#))
        .collect();
    let values: Vec<&str> = columns.iter().map(|(_, value)| value.as_str()).collect();
    let sql = format!(
        r#"INSERT INTO "{table}" ("_id", "version", {}) VALUES ('{id}', 1, {})"#,
        names.join(", "),
        values.join(", "),
    );
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(pool).await?;
    Ok(id)
}

/// `'text'`, as SQL.
fn quoted(text: impl std::fmt::Display) -> String {
    format!("'{text}'")
}

/// A project whose services, teams and labels have budgets, and the ingest
/// that counts them.
struct Fixture {
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    gate: Arc<PgValkeyBudgetGate>,
    scrub: Arc<InMemoryScrubRuleStore>,
    wal: Arc<WalBatchWriter>,
    service: Arc<OtlpIngestService>,
    app: axum::Router,
    project: Uuid,
    team: Uuid,
    label: Uuid,
    _dir: tempfile::TempDir,
    _db: ou_testkit::TestPgDatabase,
}

impl Fixture {
    /// A project that publishes its usage and has a daily logs budget of a
    /// GiB; its team owns `checkout`, with a daily logs budget of
    /// `team_budget_bytes`, and its label is on `payments`, with one of a GiB.
    /// All of it is counted in `cache`.
    async fn new(
        team_budget_bytes: u64,
        cache: Arc<dyn CacheBackend>,
    ) -> Result<Option<Self>, AnyError> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let short = Uuid::new_v4().simple().to_string();
        let project = insert(
            &pool,
            "Project",
            &[
                ("name", quoted("Usage")),
                ("slug", quoted(&short)),
                ("publishTelemetryUsageMetrics", "true".to_string()),
                ("logsDailyIngestionBudgetInGB", "1".to_string()),
            ],
        )
        .await?;
        let of_project = |name: &str| {
            vec![
                ("projectId", quoted(project)),
                ("name", quoted(name)),
                ("slug", quoted(format!("{name}-{short}"))),
            ]
        };
        let team = insert(&pool, "Team", &of_project("payments-team")).await?;
        let mut label_columns = of_project("critical");
        label_columns.push(("color", quoted("#ff0000")));
        let label = insert(&pool, "Label", &label_columns).await?;
        let checkout = insert(&pool, "Service", &of_project("checkout")).await?;
        let payments = insert(&pool, "Service", &of_project("payments")).await?;
        insert(
            &pool,
            "ServiceOwnerTeam",
            &[
                ("projectId", quoted(project)),
                ("teamId", quoted(team)),
                ("serviceId", quoted(checkout)),
            ],
        )
        .await?;
        sqlx::query(r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1, $2)"#)
            .bind(payments)
            .bind(label)
            .execute(&pool)
            .await?;
        for (owner, id, gb) in [
            ("teamId", team, team_budget_bytes as f64 / GIB),
            ("labelId", label, 1.0),
        ] {
            insert(
                &pool,
                "TelemetryIngestionTeamLabelBudget",
                &[
                    ("projectId", quoted(project)),
                    (owner, quoted(id)),
                    ("logsDailyIngestionBudgetInGB", format!("{gb:.20}")),
                ],
            )
            .await?;
        }

        let dir = tempfile::tempdir()?;
        let mut wal_config = WalBatcherConfig::new(WalConfig::new(dir.path().join("wal")));
        wal_config.max_batch_rows = 1;
        let wal = Arc::new(WalBatchWriter::open(wal_config)?);
        let keys = Arc::new(InMemoryKeyStore::new());
        keys.insert_policy(
            "mine",
            TelemetryIngestionKeyPolicy {
                project_id: project.to_string(),
                ingestion_key_id: Uuid::new_v4().to_string(),
                key_type: TelemetryIngestionKeyType::Server,
                is_enabled: true,
                expires_at: None,
                allowed_origins: vec![],
                pinned_service_name: None,
                requests_per_minute_limit: None,
            },
        );
        let gate = Arc::new(PgValkeyBudgetGate::new(pool.clone(), Arc::clone(&cache)));
        let scrub = Arc::new(InMemoryScrubRuleStore::default());
        let service = Arc::new(OtlpIngestService {
            switch: Arc::new(TelemetryIngestionSwitch::new(false)),
            key_lookup: keys,
            rpm_limiter: Arc::new(InMemoryRpmLimiter::new()),
            shedder: Arc::new(InMemoryQueueShedder::new()),
            budget_gate: Arc::clone(&gate) as Arc<dyn IngestionBudgetGate>,
            scrub_store: Arc::clone(&scrub) as Arc<dyn ou_telemetry::ScrubRuleStore>,
            pipeline_config: Arc::new(InMemoryPipelineConfigProvider::new()),
            wal_writer: Arc::clone(&wal),
            encryption_secret: "a-test-secret".into(),
            max_wire_bytes: 1024 * 1024,
            max_decompressed_bytes: 2 * 1024 * 1024,
            service_resolver: Arc::new(TelemetryServiceResolver::new(
                Arc::new(PgTelemetryServiceStore::new(pool.clone())),
                Arc::new(LocalCacheBackend::new(100)),
            )),
        });
        Ok(Some(Self {
            pool,
            cache,
            gate,
            scrub,
            wal,
            app: build_otlp_http_router(Arc::clone(&service)),
            service,
            project,
            team,
            label,
            _dir: dir,
            _db: db,
        }))
    }

    /// Sends a log line of each of `lines`, a service and its body.
    async fn send_logs(&self, lines: &[(&str, &str)]) -> Result<StatusCode, AnyError> {
        let text = |value: &str| json!({ "stringValue": value });
        let resource_logs: Vec<Value> = lines
            .iter()
            .map(|(service, body)| {
                json!({
                    "resource": { "attributes": [
                        { "key": "service.name", "value": text(service) },
                        { "key": "deployment.environment", "value": text("production") },
                    ] },
                    "scopeLogs": [{ "logRecords": [{ "body": text(body) }, { "body": text(body) }] }],
                })
            })
            .collect();
        let body = json!({ "resourceLogs": resource_logs }).to_string();
        self.send("/otlp/v1/logs", "application/json", body).await
    }

    /// Sends `body`, of this content type, to `path`.
    async fn send(
        &self,
        path: &str,
        content_type: &str,
        body: impl Into<Body>,
    ) -> Result<StatusCode, AnyError> {
        let response = self
            .app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(path)
                    .header("content-type", content_type)
                    .header(HEADER_ONEUPTIME_TOKEN, "mine")
                    .body(body.into())?,
            )
            .await?;
        Ok(response.status())
    }

    /// Sends a log line of `service` over gRPC, and the status it ended with.
    async fn send_log_over_grpc(&self, service: &str, body: &str) -> Result<String, AnyError> {
        let request = encode_logs_protobuf(&OtlpLogsRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(OtlpResource {
                    attributes: vec![KeyValue {
                        key: "service.name".into(),
                        value: AnyValue::String(service.into()),
                    }],
                    ..OtlpResource::default()
                }),
                scope_logs: vec![ScopeLogs {
                    log_records: vec![OtlpLogRecord {
                        body: Some(AnyValue::String(body.into())),
                        ..OtlpLogRecord::default()
                    }],
                    ..ScopeLogs::default()
                }],
                ..ResourceLogs::default()
            }],
        });
        self.send_over_grpc(&request).await
    }

    /// Sends `message` as an export of logs over gRPC, and the status it ended with.
    async fn send_over_grpc(&self, message: &[u8]) -> Result<String, AnyError> {
        let server =
            spawn_otlp_grpc_server("127.0.0.1:0".parse()?, Arc::clone(&self.service)).await?;
        let stream = tokio::net::TcpStream::connect(server.local_addr).await?;
        let (mut sender, connection) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(stream))
                .await?;
        let connection = tokio::spawn(connection);
        let response = sender
            .send_request(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("http://{}{GRPC_PATH_LOGS}", server.local_addr))
                    .header("content-type", "application/grpc")
                    .header("te", "trailers")
                    .header(HEADER_ONEUPTIME_TOKEN, "mine")
                    .body(Full::new(Bytes::from(encode_grpc_frame(message, false))))?,
            )
            .await?;
        let status = |headers: &http::HeaderMap| {
            let value = headers.get("grpc-status")?.to_str().ok()?;
            Some(value.to_string())
        };
        let refused = status(response.headers());
        let body = response.into_body().collect().await?;
        connection.abort();
        server.shutdown().await;
        Ok(refused
            .or_else(|| body.trailers().and_then(status))
            .ok_or("the call ended without a status")?)
    }

    /// What was stored so far, by service: its rows, and their bytes.
    async fn stored(&self) -> Result<HashMap<String, (usize, u64)>, AnyError> {
        let mut stored: HashMap<String, (usize, u64)> = HashMap::new();
        for record in self.wal.wal().read_pending().await? {
            if !matches!(record.table.as_str(), "LogItemV3" | "ExceptionItemV3") {
                continue;
            }
            // A record holds a batch's rows, a line each.
            for line in record.payload.split(|byte| *byte == b'\n') {
                if line.is_empty() {
                    continue;
                }
                let row: Value = serde_json::from_slice(line)?;
                let name = row["attributes"]["oneuptime.service.name"]
                    .as_str()
                    .ok_or("the row names its service")?
                    .to_string();
                let (rows, bytes) = stored.entry(name).or_default();
                *rows += 1;
                *bytes += estimate_row_bytes(&row);
            }
        }
        Ok(stored)
    }

    fn day_key(&self, scope: &str, scope_id: Uuid, signal: &str) -> String {
        let day = compute_budget_day(Utc::now(), None, None);
        budget_day_key(&day.id, scope, &scope_id.to_string(), signal)
    }

    /// A day counter's field.
    async fn counted(&self, key: &str, field: &str) -> Result<u64, AnyError> {
        let value = self.cache.hash_get(key, field).await?;
        Ok(value.map_or(Ok(0), |value| value.parse())?)
    }

    /// The usage the project's resources counted in this bucket and the one
    /// before, should a bucket have ended meanwhile.
    async fn usage(&self) -> Result<Vec<UsageEntry>, AnyError> {
        let project = [self.project.to_string()];
        let mut entries = Vec::new();
        let now = usage_bucket_id(Utc::now());
        for bucket in [now - 1, now] {
            entries.extend(
                read_usage(&*self.cache, bucket, &project)
                    .await?
                    .into_iter()
                    .flatten(),
            );
        }
        Ok(entries)
    }

    /// Forgets everything the test counted.
    async fn clean(&self) -> TestResult {
        let day = compute_budget_day(Utc::now(), None, None);
        let now = usage_bucket_id(Utc::now());
        for bucket in [now - 1, now] {
            delete_usage(&*self.cache, bucket, &[self.project.to_string()]).await?;
        }
        let project = self.project.to_string();
        let mut keys = vec![
            self.day_key("team", self.team, "logs"),
            self.day_key("label", self.label, "logs"),
        ];
        let signals = ["logs", "traces", "metrics", "profiles", "security-events"];
        for signal in signals {
            keys.push(self.day_key("project", self.project, signal));
            keys.push(budget_rate_key("project", &project, signal));
        }
        let members: Vec<String> = ["project", "team", "label"]
            .into_iter()
            .zip([self.project, self.team, self.label])
            .flat_map(|(scope, id)| {
                signals.map(|signal| format!("{project}|{scope}|{id}|{signal}"))
            })
            .collect();
        let active = budget_active_set_key(&day.id);
        self.cache.set_remove(&active, &members).await?;
        for key in keys {
            self.cache.delete(&key).await?;
        }
        Ok(())
    }
}

/// Runs `test` on a server that keeps its counters itself and on one with a Valkey, each with a
/// project of its own.
async fn on_each_cache(
    team_budget_bytes: u64,
    test: impl AsyncFn(&Fixture) -> TestResult,
) -> TestResult {
    for cache in each_server_cache().await? {
        let fixture = ou_testkit::or_skip!(Fixture::new(team_budget_bytes, cache).await?);
        let outcome = test(&fixture).await;
        fixture.clean().await?;
        outcome?;
    }
    Ok(())
}

#[tokio::test]
async fn an_export_counts_what_it_stored_in_every_budget_and_its_services_usage() -> TestResult {
    on_each_cache(1024 * 1024, async |fixture| {
        let status = fixture
            .send_logs(&[
                ("checkout", "order placed"),
                ("payments", "charged"),
                ("search", "indexed"),
            ])
            .await?;
        assert_eq!(status, StatusCode::OK);

        let stored = fixture.stored().await?;
        let bytes_of = |service: &str| stored.get(service).map_or(0, |(_, bytes)| *bytes);
        assert!(bytes_of("checkout") > 64 * 2, "{stored:?}");
        let total: u64 = stored.values().map(|(_, bytes)| bytes).sum();

        // Every budget counts the rows as they are stored, not the body as it
        // arrived: the project's all of them, a team's and a label's their own.
        let project_day = fixture.day_key("project", fixture.project, "logs");
        assert_eq!(fixture.counted(&project_day, "used").await?, total);
        assert_eq!(
            fixture
                .counted(&fixture.day_key("team", fixture.team, "logs"), "used")
                .await?,
            bytes_of("checkout")
        );
        assert_eq!(
            fixture
                .counted(&fixture.day_key("label", fixture.label, "logs"), "used")
                .await?,
            bytes_of("payments")
        );

        // And each service's usage, whether a budget counts it or not.
        let mut usage: Vec<(String, String, u64)> = fixture
            .usage()
            .await?
            .into_iter()
            .map(|entry| {
                assert_eq!(entry.signal_slug, "logs");
                (entry.resource_type, entry.resource_name, entry.bytes)
            })
            .collect();
        usage.sort();
        let expected = ["checkout", "payments", "search"].map(|service| {
            (
                "OpenTelemetry".to_string(),
                service.to_string(),
                bytes_of(service),
            )
        });
        assert_eq!(usage, expected);

        // The budgets are among the day's scopes the budget metrics publish,
        // and the project among the bucket's the usage metrics do.
        let day = compute_budget_day(Utc::now(), None, None);
        let active = budget_active_set_key(&day.id);
        let scopes = fixture.cache.set_members(&active).await?;
        for (scope, id) in [("team", fixture.team), ("label", fixture.label)] {
            let member = format!("{}|{scope}|{id}|logs", fixture.project);
            assert!(scopes.contains(&member), "{member}: {scopes:?}");
        }
        let now = usage_bucket_id(Utc::now());
        let mut counting = list_usage_projects(&*fixture.cache, now).await?;
        counting.extend(list_usage_projects(&*fixture.cache, now - 1).await?);
        assert!(counting.contains(&fixture.project.to_string()));
        Ok(())
    })
    .await
}

#[tokio::test]
async fn an_export_over_grpc_counts_what_it_stored_too() -> TestResult {
    on_each_cache(1024 * 1024, async |fixture| {
        let status = fixture
            .send_log_over_grpc("checkout", "order placed")
            .await?;
        assert_eq!(status, "0");

        let stored = fixture.stored().await?;
        let checkout = stored.get("checkout").map_or(0, |(_, bytes)| *bytes);
        assert!(checkout > 64, "{stored:?}");
        let project_day = fixture.day_key("project", fixture.project, "logs");
        assert_eq!(fixture.counted(&project_day, "used").await?, checkout);
        let team_day = fixture.day_key("team", fixture.team, "logs");
        assert_eq!(fixture.counted(&team_day, "used").await?, checkout);
        let usage: Vec<u64> = fixture.usage().await?.iter().map(|e| e.bytes).collect();
        assert_eq!(usage, [checkout]);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_team_that_used_up_its_budget_has_its_services_dropped_and_no_one_elses() -> TestResult {
    // Any batch of checkout's takes the team past its budget.
    on_each_cache(100, async |fixture| {
        let both = [("checkout", "order placed"), ("payments", "charged")];
        assert_eq!(fixture.send_logs(&both).await?, StatusCode::OK);
        let first = fixture.stored().await?;
        assert!(
            first.contains_key("checkout"),
            "the last batch with room is stored whole"
        );

        // The sender is not told: it is answered as ever.
        assert_eq!(fixture.send_logs(&both).await?, StatusCode::OK);
        let stored = fixture.stored().await?;
        assert_eq!(stored.get("checkout"), first.get("checkout"));
        assert_eq!(
            stored.get("payments").map(|(rows, _)| *rows),
            Some(4),
            "{stored:?}"
        );

        let team_day = fixture.day_key("team", fixture.team, "logs");
        let checkout = stored.get("checkout").map_or(0, |(_, bytes)| *bytes);
        assert_eq!(fixture.counted(&team_day, "used").await?, checkout);
        assert!(fixture.counted(&team_day, "dropped").await? > 0);
        assert_eq!(fixture.counted(&team_day, "droppedRequests").await?, 1);
        assert!(fixture.counted(&team_day, "exhaustedAt").await? > 0);

        // What was dropped counts in neither the project's budget nor the usage.
        let total: u64 = stored.values().map(|(_, bytes)| bytes).sum();
        let project_day = fixture.day_key("project", fixture.project, "logs");
        assert_eq!(fixture.counted(&project_day, "used").await?, total);
        let usage: u64 = fixture.usage().await?.iter().map(|entry| entry.bytes).sum();
        assert_eq!(usage, total);
        Ok(())
    })
    .await
}

/// A team's budget saved on this server, through the service the API saves with, holds for
/// the very next batch, as Node's server that saved it read it again at once
/// (`forgetProject`); so does deleting it.
#[tokio::test]
async fn a_team_budget_saved_on_this_server_holds_for_the_very_next_batch() -> TestResult {
    // A GiB a day: checkout's batches fit, and the budget is remembered for a minute.
    on_each_cache(GIB as u64, async |fixture| {
        let checkout = [("checkout", "order placed")];
        assert_eq!(fixture.send_logs(&checkout).await?, StatusCode::OK);
        let first = fixture.stored().await?;
        let rows_of_a_batch = first.get("checkout").map(|(rows, _)| *rows);
        assert!(rows_of_a_batch.is_some_and(|rows| rows > 0), "{first:?}");

        let mut hooks = PgHookRegistry::new();
        hooks.register(
            "TelemetryIngestionTeamLabelBudget",
            Arc::new(TeamLabelBudgetHooks::new(Some(fixture.pool.clone()))),
        )?;
        let api = PgService::new(
            Arc::new(SqlxPgExecutor::new(fixture.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let table = ou_db_pg::find_table("TelemetryIngestionTeamLabelBudget").ok_or("the table")?;
        let budget: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "TelemetryIngestionTeamLabelBudget" WHERE "teamId" = $1"#,
        )
        .bind(fixture.team)
        .fetch_one(&fixture.pool)
        .await?;
        let root = InteractionProps::root();

        // Cut to a few bytes, which checkout's first batch used up.
        let cut = json!({ "logsDailyIngestionBudgetInGB": "0.00000001" });
        let cut = cut.as_object().cloned().unwrap_or_default();
        assert_eq!(
            api.update_one_by_id(table, budget, cut, None, &root)
                .await?,
            1
        );
        assert_eq!(fixture.send_logs(&checkout).await?, StatusCode::OK);
        assert_eq!(
            fixture.stored().await?.get("checkout"),
            first.get("checkout"),
            "the batch right after the save is held to it"
        );

        // Deleted: the very next batch of checkout's has no team budget to be held to.
        assert_eq!(api.delete_one_by_id(table, budget, false, &root).await?, 1);
        assert_eq!(fixture.send_logs(&checkout).await?, StatusCode::OK);
        assert_eq!(
            fixture
                .stored()
                .await?
                .get("checkout")
                .map(|(rows, _)| *rows),
            rows_of_a_batch.map(|rows| rows * 2)
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_batch_that_could_not_be_stored_counts_nothing() -> TestResult {
    on_each_cache(1024, async |fixture| {
        // Its sender is told to send it again, and it counts then.
        fixture
            .scrub
            .set_unreadable(fixture.project.to_string(), true);
        let line = [("checkout", "order placed")];
        assert_eq!(
            fixture.send_logs(&line).await?,
            StatusCode::SERVICE_UNAVAILABLE
        );
        let project_day = fixture.day_key("project", fixture.project, "logs");
        assert_eq!(fixture.counted(&project_day, "used").await?, 0);
        assert!(fixture.usage().await?.is_empty());

        fixture
            .scrub
            .set_unreadable(fixture.project.to_string(), false);
        assert_eq!(fixture.send_logs(&line).await?, StatusCode::OK);
        let total: u64 = fixture.stored().await?.values().map(|(_, b)| b).sum();
        assert!(total > 0);
        assert_eq!(fixture.counted(&project_day, "used").await?, total);
        Ok(())
    })
    .await
}

/// A body is counted before it is read. One that turns out to be no OTLP is refused for good.
#[tokio::test]
async fn a_body_that_cannot_be_read_counts_nothing() -> TestResult {
    on_each_cache(1024, async |fixture| {
        sqlx::query(
            r#"UPDATE "Project" SET "tracesDailyIngestionBudgetInGB" = 1, "metricsDailyIngestionBudgetInGB" = 1, "profilesDailyIngestionBudgetInGB" = 1 WHERE "_id" = $1"#,
        )
        .bind(fixture.project)
        .execute(&fixture.pool)
        .await?;
        fixture.gate.clear_project_cache(None);
        let no_otlp = vec![0xff; 4_096];
        for signal in ["logs", "traces", "metrics", "profiles"] {
            let path = format!("/otlp/v1/{signal}");
            let sent = fixture.send(&path, "application/x-protobuf", no_otlp.clone());
            assert_eq!(sent.await?, StatusCode::BAD_REQUEST, "{signal}");
            let day = fixture.day_key("project", fixture.project, signal);
            assert_eq!(fixture.counted(&day, "used").await?, 0, "{signal}");
        }
        // INVALID_ARGUMENT, which an exporter does not send again.
        assert_eq!(fixture.send_over_grpc(&no_otlp).await?, "3");
        let day = fixture.day_key("project", fixture.project, "logs");
        assert_eq!(fixture.counted(&day, "used").await?, 0);

        // What is sent next counts as much as it stores.
        let sent = fixture.send_logs(&[("checkout", "order placed")]);
        assert_eq!(sent.await?, StatusCode::OK);
        let total: u64 = fixture.stored().await?.values().map(|(_, b)| b).sum();
        assert_eq!(fixture.counted(&day, "used").await?, total);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_sender_nobody_can_answer_is_dropped_over_a_used_up_day_and_never_for_its_rate(
) -> TestResult {
    on_each_cache(1024, async |fixture| {
        // A KiB of metrics a day, at a byte a second.
        sqlx::query(
            r#"UPDATE "Project" SET "metricsDailyIngestionBudgetInGB" = $2, "metricsIngestionRateLimitInMBPerSecond" = $3 WHERE "_id" = $1"#,
        )
        .bind(fixture.project)
        .bind(1024.0 / GIB)
        .bind(1.0 / (1024.0 * 1024.0))
        .execute(&fixture.pool)
        .await?;
        fixture.gate.clear_project_cache(None);
        let project = fixture.project.to_string();
        let send = |bytes| {
            fixture
                .gate
                .admit_or_drop(&project, "", BudgetSignal::Metrics, bytes)
        };
        // Two bursts far over the rate: an answered sender would be held back.
        let first = send(600).await.map_err(|refusal| refusal.message)?;
        assert_eq!(first.map(|charge| charge.counted_bytes), Some(600));
        assert!(send(600).await.is_ok());
        // The day is used up: dropped, and counted as dropped.
        let refusal = send(50).await.err().ok_or("the day is used up")?;
        assert_eq!(refusal.kind, BudgetRefusalKind::DailyBudgetExhausted);
        let day = fixture.day_key("project", fixture.project, "metrics");
        assert_eq!(fixture.counted(&day, "used").await?, 1_200);
        assert_eq!(fixture.counted(&day, "dropped").await?, 50);
        assert_eq!(fixture.counted(&day, "throttledRequests").await?, 0);
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_budget_counts_every_kind_of_resource_its_team_owns_or_its_label_is_on() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(100));
    let fixture = ou_testkit::or_skip!(Fixture::new(1024, cache).await?);
    let pool = &fixture.pool;
    let project = ("projectId", quoted(fixture.project));
    let short = Uuid::new_v4().simple().to_string();
    let host = insert(
        pool,
        "Host",
        &[
            project.clone(),
            ("name", quoted("web-1")),
            ("slug", quoted(format!("web-{short}"))),
            ("hostIdentifier", quoted("web-1")),
        ],
    )
    .await?;
    insert(
        pool,
        "HostOwnerTeam",
        &[
            project.clone(),
            ("teamId", quoted(fixture.team)),
            ("hostId", quoted(host)),
        ],
    )
    .await?;
    sqlx::query(r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1, $2)"#)
        .bind(host)
        .bind(fixture.label)
        .execute(pool)
        .await?;

    let budgets = read_project_budgets(pool, fixture.project).await?;
    assert_eq!(budgets.budgets.len(), 2);
    let counted_in = |resource: Uuid| -> Vec<Uuid> {
        budgets
            .by_resource
            .get(&resource)
            .into_iter()
            .flatten()
            .filter_map(|index| budgets.budgets.get(*index))
            .map(|budget| budget.scope_id)
            .collect()
    };
    let mut of_host = counted_in(host);
    of_host.sort();
    let mut both = vec![fixture.team, fixture.label];
    both.sort();
    assert_eq!(of_host, both);

    // Another project's teams and labels count nothing here.
    let elsewhere = read_project_budgets(pool, Uuid::new_v4()).await?;
    assert!(elsewhere.budgets.is_empty() && elsewhere.by_resource.is_empty());

    // A deleted label is on nothing.
    sqlx::query(r#"UPDATE "Label" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(fixture.label)
        .execute(pool)
        .await?;
    let budgets = read_project_budgets(pool, fixture.project).await?;
    let of_host: Vec<usize> = budgets.by_resource.get(&host).cloned().unwrap_or_default();
    assert_eq!(of_host.len(), 1);
    fixture.clean().await
}
