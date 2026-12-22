//! `Llm:EvaluateLlmCostBudgets` (ou-workers) on the AI calls and usage metrics as this
//! server's OTLP ingestion writes them: through `OtlpIngestService` and its write-ahead log
//! into ClickHouse, the services named by `service.name` made in PostgreSQL. Each budget
//! counts the spend of its scope, each model call once and each counter by what it grew, is
//! stamped for the Budgets tab and posts the gauges a Metrics monitor warns on; a budget on
//! the provider accounts, which this server does not read, is left as it was (#14466).

use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement, WalConfig};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_telemetry::auth::{
    AuthorizedIngest, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::{
    AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData,
    OtlpMetricsRequest, OtlpResource, OtlpSpan, OtlpTracesRequest, ResourceMetrics, ResourceSpans,
    ScopeMetrics, ScopeSpans,
};
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::llm_budgets::{
    utc_day_start, LLM_BUDGET_ID_ATTRIBUTE, LLM_BUDGET_MODEL_ATTRIBUTE,
    LLM_BUDGET_PERCENT_METRIC_NAME, LLM_BUDGET_PROVIDER_ATTRIBUTE, LLM_BUDGET_SERVICE_ID_ATTRIBUTE,
    LLM_BUDGET_SPEND_METRIC_NAME, LLM_COST_BUDGETS_JOB_NAME, LLM_PROVIDER_COST_METRIC_NAME,
};
use ou_workers::{register_executors, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tempfile::tempdir;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn text(key: &str, value: &str) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    }
}

fn number(key: &str, value: f64) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::Double(value),
    }
}

fn whole(key: &str, value: i64) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::Int(value),
    }
}

fn nanos(at: DateTime<Utc>) -> u64 {
    u64::try_from(at.timestamp_nanos_opt().unwrap_or_default()).unwrap_or_default()
}

fn ingestion_key(project_id: Uuid) -> AuthorizedIngest {
    AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: ou_telemetry::auth::BatchCount::default(),
    }
}

/// The ingestion the OTLP endpoints run, writing to a write-ahead log in `wal_dir`.
fn ingestion(
    pool: PgPool,
    wal_dir: &std::path::Path,
) -> Result<(OtlpIngestService, Arc<WalBatchWriter>), Box<dyn std::error::Error>> {
    let resolver = Arc::new(TelemetryServiceResolver::new(
        Arc::new(PgTelemetryServiceStore::new(pool)),
        Arc::new(LocalCacheBackend::new(4096)),
    ));
    let wal_writer = Arc::new(WalBatchWriter::open(WalBatcherConfig::new(
        WalConfig::new(wal_dir),
    ))?);
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: wal_writer.clone(),
        encryption_secret: "llm-cost-budgets-test-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: resolver,
    };
    Ok((service, wal_writer))
}

/// One AI call of a GenAI instrumentation: its ids, kind of call, provider, model and cost.
struct Call<'a> {
    trace: &'a str,
    span: &'a str,
    parent: &'a str,
    operation: &'a str,
    agent: Option<&'a str>,
    system: &'a str,
    model: &'a str,
    cost: f64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

fn call(call: Call<'_>) -> OtlpSpan {
    let mut attributes = vec![
        text("gen_ai.operation.name", call.operation),
        text("gen_ai.system", call.system),
        text("gen_ai.request.model", call.model),
        whole("gen_ai.usage.input_tokens", 1_000),
        whole("gen_ai.usage.output_tokens", 200),
        number("gen_ai.usage.cost", call.cost),
    ];
    if let Some(agent) = call.agent {
        attributes.push(text("gen_ai.agent.name", agent));
    }
    OtlpSpan {
        trace_id: call.trace.to_string(),
        span_id: call.span.to_string(),
        parent_span_id: call.parent.to_string(),
        name: format!("{} {}", call.operation, call.model),
        kind: 3,
        start_time_unix_nano: nanos(call.start),
        end_time_unix_nano: nanos(call.end),
        attributes,
        ..Default::default()
    }
}

fn traces(service: &str, spans: Vec<OtlpSpan>) -> OtlpTracesRequest {
    OtlpTracesRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(OtlpResource {
                attributes: vec![text("service.name", service)],
                dropped_attributes_count: 0,
            }),
            scope_spans: vec![ScopeSpans {
                scope: None,
                spans,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

/// A counter's points: (when, value, its attributes).
type Points = Vec<(DateTime<Utc>, f64, Vec<KeyValue>)>;

/// One counter a coding tool or an SDK sends: `temporality` 1 is delta, 2 cumulative.
fn counter(name: &str, temporality: i32, started: DateTime<Utc>, points: Points) -> OtlpMetric {
    OtlpMetric {
        name: name.to_string(),
        description: String::new(),
        unit: "USD".to_string(),
        data: OtlpMetricData::Sum {
            data_points: points
                .into_iter()
                .map(|(at, value, attributes)| NumberDataPoint {
                    attributes,
                    start_time_unix_nano: nanos(started),
                    time_unix_nano: nanos(at),
                    value: Some(NumberValue::Double(value)),
                    ..Default::default()
                })
                .collect(),
            aggregation_temporality: temporality,
            is_monotonic: true,
        },
    }
}

fn metrics(service: &str, counters: Vec<OtlpMetric>) -> OtlpMetricsRequest {
    OtlpMetricsRequest {
        resource_metrics: vec![ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![text("service.name", service)],
                dropped_attributes_count: 0,
            }),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: counters,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }],
    }
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'LLM budgets', $1) RETURNING _id"#,
    )
    .bind(format!("llm-budgets-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
}

/// The service ingestion made for `name`.
async fn service_named(pool: &PgPool, project_id: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "Service" WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_one(pool)
    .await
}

#[derive(Default)]
struct BudgetSeed<'a> {
    name: &'a str,
    daily: f64,
    service_id: Option<Uuid>,
    llm_system: Option<&'a str>,
    llm_model: Option<&'a str>,
    providers: bool,
}

async fn seed_budget(
    pool: &PgPool,
    project_id: Uuid,
    seed: BudgetSeed<'_>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "LlmCostBudget"
           (version, "projectId", name, "isEnabled", "dailyBudgetInUSD", "serviceId", "llmSystem",
            "llmModel", "spendSource")
           VALUES (1, $1, $2, TRUE, $3::float8::numeric, $4, $5, $6, $7)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(seed.name)
    .bind(seed.daily)
    .bind(seed.service_id)
    .bind(seed.llm_system)
    .bind(seed.llm_model)
    .bind(if seed.providers { "providers" } else { "calls" })
    .fetch_one(pool)
    .await
}

/// A budget's stamp: its spend today, and when it was evaluated.
type Stamp = (Option<f64>, Option<DateTime<Utc>>);

async fn stamp(pool: &PgPool, id: Uuid) -> Result<Stamp, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "currentDaySpendInUSD"::float8, "spendLastEvaluatedAt"
           FROM "LlmCostBudget" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|actual| (actual - expected).abs() < 1e-9)
}

/// A project's budget gauges: (metric, budget id, value, attributes), by metric then budget.
async fn gauges(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<Vec<(String, String, f64, Map<String, Value>)>, Box<dyn std::error::Error>> {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT name, attributes['oneuptime.llm.budget.id'] AS budget, value, attributes FROM MetricItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND metricPointType = 'Gauge' AND name IN (");
    statement.push_param(ChParamType::String, LLM_BUDGET_SPEND_METRIC_NAME);
    statement.push_sql(", ");
    statement.push_param(ChParamType::String, LLM_BUDGET_PERCENT_METRIC_NAME);
    statement.push_sql(") ORDER BY name, budget");
    Ok(clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?
        .into_iter()
        .map(|row| {
            (
                row["name"].as_str().unwrap_or_default().to_string(),
                row["budget"].as_str().unwrap_or_default().to_string(),
                row["value"].as_f64().unwrap_or(f64::NAN),
                row["attributes"].as_object().cloned().unwrap_or_default(),
            )
        })
        .collect())
}

#[tokio::test]
async fn each_budget_counts_its_scope_s_ai_calls_and_usage_metrics_as_ingestion_wrote_them(
) -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let wal_dir = tempdir()?;
    let (ingest, wal) = ingestion(pool.clone(), wal_dir.path())?;

    let now = Utc::now();
    let day_start = utc_day_start(now);
    // Everything lands today, in order, however soon after midnight this runs.
    let t0 = day_start + (now - day_start) / 2;
    let at = |micros: i64| t0 + Duration::microseconds(micros);

    // Project A: an app that sends its AI calls (and a cost metric beside them), and two
    // coding tools that send only usage metrics.
    let project = seed_project(&pool).await?;
    let key = ingestion_key(project);
    let calls = vec![
        // An agent run reports the cost of the model call made inside it: counted once.
        call(Call {
            trace: "0af7651916cd43dd8448eb211c80319c",
            span: "b7ad6b7169203331",
            parent: "",
            operation: "invoke_agent",
            agent: Some("triage"),
            system: "openai",
            model: "gpt-4o",
            cost: 0.5,
            start: at(0),
            end: at(1_000),
        }),
        call(Call {
            trace: "0af7651916cd43dd8448eb211c80319c",
            span: "00f067aa0ba902b7",
            parent: "b7ad6b7169203331",
            operation: "chat",
            agent: None,
            system: "openai",
            model: "gpt-4o",
            cost: 0.5,
            start: at(100),
            end: at(900),
        }),
        // Sent under Azure OpenAI's old name, stored under the conventions' one.
        call(Call {
            trace: "4bf92f3577b34da6a3ce929d0e0e4736",
            span: "53995c3f42cd8ad8",
            parent: "",
            operation: "chat",
            agent: None,
            system: "az.ai.openai",
            model: "gpt-4o",
            cost: 0.25,
            start: at(2_000),
            end: at(2_500),
        }),
        // Yesterday's call is not today's spend.
        call(Call {
            trace: "5b8efff798038103d269b633813fc60c",
            span: "eee19b7ec3c1b174",
            parent: "",
            operation: "chat",
            agent: None,
            system: "openai",
            model: "gpt-4o",
            cost: 100.0,
            start: day_start - Duration::hours(1),
            end: day_start - Duration::hours(1) + Duration::seconds(1),
        }),
    ];
    let stats = ingest
        .ingest_typed_traces(&key, &traces("support-bot", calls), None)
        .await?;
    assert_eq!(stats.accepted_rows, 4);
    // The app's own cost metric: its AI calls already count it.
    ingest
        .ingest_typed_metrics(
            &key,
            &metrics(
                "support-bot",
                vec![counter(
                    "gen_ai.client.cost",
                    1,
                    at(2_900),
                    vec![(at(3_000), 9.0, vec![text("gen_ai.system", "openai")])],
                )],
            ),
            None,
        )
        .await?;
    // Claude Code's running cost, cumulative, restarted from zero at 1.0: 2 + 1 + 1.
    let session = || {
        vec![
            text("model", "claude-sonnet-4-5"),
            text("session.id", "s-1"),
        ]
    };
    ingest
        .ingest_typed_metrics(
            &key,
            &metrics(
                "claude-code",
                vec![counter(
                    "claude_code.cost.usage",
                    2,
                    at(3_000),
                    vec![
                        (at(4_000), 2.0, session()),
                        (at(5_000), 3.0, session()),
                        (at(6_000), 1.0, session()),
                    ],
                )],
            ),
            None,
        )
        .await?;
    // Codex's turns, in millionths of a USD: 0.75.
    ingest
        .ingest_typed_metrics(
            &key,
            &metrics(
                "codex",
                vec![counter(
                    "codex.turn.cost_microusd",
                    1,
                    at(6_500),
                    vec![
                        (at(7_000), 500_000.0, Vec::new()),
                        (at(8_000), 250_000.0, Vec::new()),
                    ],
                )],
            ),
            None,
        )
        .await?;

    // Project B: one budget on a model, read narrowed to it.
    let other = seed_project(&pool).await?;
    let other_key = ingestion_key(other);
    let other_calls = [
        ("4c721bc0a4eef1e1", "claude-sonnet-4-5", 0.3),
        ("9a3d2b9d1cbf0e2f", "gpt-4o", 3.0),
    ]
    .into_iter()
    .map(|(span, model, cost)| {
        call(Call {
            trace: "6e0c63257de34c926f9efcd03927272e",
            span,
            parent: "",
            operation: "chat",
            agent: None,
            system: "anthropic",
            model,
            cost,
            start: at(1_000),
            end: at(1_500),
        })
    })
    .collect();
    ingest
        .ingest_typed_traces(&other_key, &traces("agent", other_calls), None)
        .await?;
    ingest
        .ingest_typed_metrics(
            &other_key,
            &metrics(
                "claude-code",
                vec![counter(
                    "claude_code.cost.usage",
                    1,
                    at(1_900),
                    vec![
                        (at(2_000), 0.7, vec![text("model", "claude-sonnet-4-5")]),
                        (at(2_000), 5.0, vec![text("model", "claude-opus-4-1")]),
                    ],
                )],
            ),
            None,
        )
        .await?;

    // What the WAL holds reaches ClickHouse, as the server's drain sends it.
    wal.flush_all_to_wal().await?;
    assert!(wal.drain_wal_to_clickhouse(&clickhouse).await? > 0);

    let support_bot = service_named(&pool, project, "support-bot").await?;
    let everything = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "All AI",
            daily: 10.0,
            ..BudgetSeed::default()
        },
    )
    .await?;
    let azure = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Support bot on Azure",
            daily: 0.2,
            service_id: Some(support_bot),
            llm_system: Some("azure.ai.openai"),
            ..BudgetSeed::default()
        },
    )
    .await?;
    let provider_bill = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Provider bill",
            daily: 50.0,
            providers: true,
            ..BudgetSeed::default()
        },
    )
    .await?;
    // A budget on one provider's model, named as the product titles the provider.
    let openai_bill = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "OpenAI's gpt-4o",
            daily: 6.0,
            llm_system: Some("OpenAI"),
            llm_model: Some("gpt-4o"),
            providers: true,
            ..BudgetSeed::default()
        },
    )
    .await?;
    // What the project's provider accounts billed, as the connections' reads keep it: today
    // OpenAI's gpt-4o and Anthropic, and yesterday's, which no budget counts today.
    let bill = |provider: &str, model: &str, cost: f64, at: DateTime<Utc>| {
        json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "name": LLM_PROVIDER_COST_METRIC_NAME,
            "time": at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            "timeUnixNano": u64::try_from(at.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0),
            "metricPointType": "Sum",
            "aggregationTemporality": "Delta",
            "isMonotonic": false,
            "value": cost,
            "attributes": { "gen_ai.provider.name": provider, "gen_ai.request.model": model },
            "attributeKeys": ["gen_ai.provider.name", "gen_ai.request.model"],
            "entityKeys": [],
            "retentionDate": (at + Duration::days(15)).format("%Y-%m-%d %H:%M:%S").to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
    };
    let mut bytes = Vec::new();
    for row in [
        bill("openai", "gpt-4o", 3.0, day_start),
        bill("anthropic", "claude-opus-5-5", 1.5, day_start),
        bill("openai", "gpt-4o", 100.0, day_start - Duration::days(1)),
    ] {
        bytes.extend_from_slice(&serde_json::to_vec(&row)?);
        bytes.push(b'\n');
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", &bytes)
        .await?;
    let sonnet = seed_budget(
        &pool,
        other,
        BudgetSeed {
            name: "Sonnet",
            daily: 2.0,
            llm_model: Some("claude-sonnet-4-5"),
            ..BudgetSeed::default()
        },
    )
    .await?;

    // The job, as the worker runs it.
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_clickhouse(clickhouse.clone());
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, &deps);
    let spec = find_job_spec(LLM_COST_BUDGETS_JOB_NAME, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        LLM_COST_BUDGETS_JOB_NAME,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await?;
    assert_eq!(stub.execution_count(LLM_COST_BUDGETS_JOB_NAME), 0);
    assert_eq!(result.records_processed, 5, "{}", result.summary);
    assert_eq!(result.summary, "evaluated 5 LLM cost budget(s)");

    // The support bot's calls (0.5 + 0.25), Claude Code's growth (4) and Codex's turns (0.75).
    let (spend, evaluated_at) = stamp(&pool, everything).await?;
    assert!(close(spend, 5.5), "{spend:?}");
    assert!(evaluated_at.is_some_and(|evaluated| evaluated >= now));
    let (spend, _) = stamp(&pool, azure).await?;
    assert!(close(spend, 0.25), "{spend:?}");
    // The agent's call on Sonnet (0.3) and Claude Code's points on it (0.7).
    let (spend, _) = stamp(&pool, sonnet).await?;
    assert!(close(spend, 1.0), "{spend:?}");
    // The provider accounts' bill today, of every provider (3 + 1.5), and of OpenAI's gpt-4o;
    // never the app's own cost metrics, which the bill already holds.
    let (spend, _) = stamp(&pool, provider_bill).await?;
    assert!(close(spend, 4.5), "{spend:?}");
    let (spend, _) = stamp(&pool, openai_bill).await?;
    assert!(close(spend, 3.0), "{spend:?}");

    let mut published: Vec<(String, String, f64)> = gauges(&clickhouse, project)
        .await?
        .into_iter()
        .map(|(name, budget, value, attributes)| {
            let attribute = |key: &str| attributes.get(key).and_then(Value::as_str);
            if budget == azure.to_string() {
                assert_eq!(
                    attribute(LLM_BUDGET_SERVICE_ID_ATTRIBUTE),
                    Some(support_bot.to_string().as_str())
                );
                assert_eq!(
                    attribute(LLM_BUDGET_PROVIDER_ATTRIBUTE),
                    Some("azure.ai.openai")
                );
            } else if budget == openai_bill.to_string() {
                // A bill names no service: only the provider and the model.
                assert_eq!(attribute(LLM_BUDGET_SERVICE_ID_ATTRIBUTE), None);
                assert_eq!(attribute(LLM_BUDGET_PROVIDER_ATTRIBUTE), Some("OpenAI"));
                assert_eq!(attribute(LLM_BUDGET_MODEL_ATTRIBUTE), Some("gpt-4o"));
            } else {
                // A budget on the whole project names only itself.
                assert_eq!(attributes.len(), 2, "{attributes:?}");
                assert!(
                    [everything.to_string(), provider_bill.to_string()]
                        .iter()
                        .any(|id| attribute(LLM_BUDGET_ID_ATTRIBUTE) == Some(id.as_str())),
                    "{attributes:?}"
                );
            }
            (name, budget, value)
        })
        .collect();
    published.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let mut expected = vec![
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            everything.to_string(),
            55.0,
        ),
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            azure.to_string(),
            125.0,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            everything.to_string(),
            5.5,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            azure.to_string(),
            0.25,
        ),
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            provider_bill.to_string(),
            9.0,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            provider_bill.to_string(),
            4.5,
        ),
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            openai_bill.to_string(),
            50.0,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            openai_bill.to_string(),
            3.0,
        ),
    ];
    expected.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    assert_eq!(published.len(), expected.len(), "{published:?}");
    for (actual, expected) in published.iter().zip(&expected) {
        assert_eq!((&actual.0, &actual.1), (&expected.0, &expected.1));
        assert!((actual.2 - expected.2).abs() < 1e-9, "{actual:?}");
    }
    let published = gauges(&clickhouse, other).await?;
    assert_eq!(published.len(), 2, "{published:?}");
    for (name, budget, value, attributes) in &published {
        assert_eq!(*budget, sonnet.to_string());
        assert_eq!(
            attributes
                .get(LLM_BUDGET_MODEL_ATTRIBUTE)
                .and_then(Value::as_str),
            Some("claude-sonnet-4-5")
        );
        let expected = if name == LLM_BUDGET_SPEND_METRIC_NAME {
            1.0
        } else {
            50.0
        };
        assert!((value - expected).abs() < 1e-9, "{name}: {value}");
    }

    // The two names are in the project's metric picker, with their units.
    let registered: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "unit" FROM "MetricType"
           WHERE "projectId" = $1 AND "name" LIKE 'oneuptime.llm.budget.%' AND "deletedAt" IS NULL
           ORDER BY "name""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        registered,
        vec![
            (
                LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
                Some("%".to_string())
            ),
            (
                LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
                Some("USD".to_string())
            ),
        ]
    );
    Ok(())
}
