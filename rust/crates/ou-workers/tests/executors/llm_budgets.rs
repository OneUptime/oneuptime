//! `Llm:EvaluateLlmCostBudgets` on live Postgres and ClickHouse: each budget's spend so far
//! today, from the AI calls and usage metrics in its scope, stamped on the budget and
//! published as the two gauges a monitor alerts on. A budget on the connected provider
//! accounts, which this server does not read, is left as it was (#14466 finding 3).

use crate::fixtures::{deps, run_job, run_job_failing, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ChParamType, ClickHouseClient, QuerySettings, Statement};
use ou_db_pg::testing::ToldWorkflows;
use ou_telemetry::otlp_codec::{
    span_to_row, AnyValue, KeyValue, OtlpSpan, RowMaterializeContext, ScalarEntityKeys,
};
use ou_telemetry::pipelines::{LlmModelPriceService, LlmPriceOverrides};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::llm_budgets::{
    utc_day_start, LLM_BUDGET_ID_ATTRIBUTE, LLM_BUDGET_MODEL_ATTRIBUTE, LLM_BUDGET_NAME_ATTRIBUTE,
    LLM_BUDGET_PERCENT_METRIC_NAME, LLM_BUDGET_PROVIDER_ATTRIBUTE, LLM_BUDGET_SERVICE_ID_ATTRIBUTE,
    LLM_BUDGET_SPEND_METRIC_NAME, LLM_COST_BUDGETS_JOB_NAME,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

async fn seed_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'LLM budgets', $1) RETURNING _id"#,
    )
    .bind(format!("llm-budgets-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
}

async fn seed_service(pool: &PgPool, project_id: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

#[derive(Default)]
struct BudgetSeed<'a> {
    name: &'a str,
    daily: f64,
    service_id: Option<Uuid>,
    llm_system: Option<&'a str>,
    llm_model: Option<&'a str>,
    providers: bool,
    disabled: bool,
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
           VALUES (1, $1, $2, $3, $4::float8::numeric, $5, $6, $7, $8)
           RETURNING _id"#,
    )
    .bind(project_id)
    .bind(seed.name)
    .bind(!seed.disabled)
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

fn nanos(at: DateTime<Utc>) -> i64 {
    at.timestamp_nanos_opt().unwrap_or_default()
}

fn ch_time(at: DateTime<Utc>) -> String {
    ou_db_ch::format_clickhouse_datetime64(at)
}

fn retention() -> String {
    ou_db_ch::format_clickhouse_datetime(Utc::now() + Duration::days(15))
}

/// One AI call.
struct Call<'a> {
    project_id: Uuid,
    service_id: Uuid,
    trace: &'a str,
    span: &'a str,
    parent: Option<&'a str>,
    kind: &'a str,
    system: &'a str,
    model: &'a str,
    cost: f64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

fn call(call: Call<'_>) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": call.project_id.to_string(),
        "primaryEntityId": call.service_id.to_string(),
        "primaryEntityType": "Service",
        "startTime": ch_time(call.start),
        "endTime": ch_time(call.end),
        "startTimeUnixNano": nanos(call.start),
        "endTimeUnixNano": nanos(call.end),
        "durationUnixNano": nanos(call.end) - nanos(call.start),
        "traceId": call.trace,
        "spanId": call.span,
        "parentSpanId": call.parent,
        "name": "chat",
        "isLlmSpan": true,
        "llmSystem": call.system,
        "llmRequestModel": call.model,
        "llmCallKind": call.kind,
        "llmInputTokens": 100,
        "llmOutputTokens": 20,
        "llmTotalTokens": 120,
        "llmCost": call.cost,
        "retentionDate": retention(),
        "createdAt": ou_db_ch::format_clickhouse_datetime(call.start),
    })
}

/// One point of a cost metric.
struct Point<'a> {
    project_id: Uuid,
    service_id: Uuid,
    name: &'a str,
    temporality: &'a str,
    value: f64,
    at: DateTime<Utc>,
    series_start: DateTime<Utc>,
    attributes: Value,
}

fn point(point: Point<'_>) -> Value {
    json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": point.project_id.to_string(),
        "primaryEntityId": point.service_id.to_string(),
        "primaryEntityType": "Service",
        "name": point.name,
        "aggregationTemporality": point.temporality,
        "metricPointType": "Sum",
        "time": ch_time(point.at),
        "startTime": ch_time(point.series_start),
        "timeUnixNano": nanos(point.at),
        "startTimeUnixNano": nanos(point.series_start),
        "attributes": point.attributes,
        "value": point.value,
        "retentionDate": retention(),
        "createdAt": ou_db_ch::format_clickhouse_datetime(point.at),
    })
}

async fn insert(clickhouse: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let ndjson: String = rows.iter().map(|row| format!("{row}\n")).collect();
    clickhouse
        .insert_json_each_row_bytes(table, ndjson.as_bytes())
        .await?;
    Ok(())
}

/// One budget gauge: its metric, budget id, value and attributes.
type Gauge = (String, String, f64, Map<String, Value>);

/// A project's budget gauges, by metric then budget.
async fn gauges(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<Vec<Gauge>, Box<dyn std::error::Error>> {
    let mut statement = Statement::new();
    statement.push_sql(
        "SELECT name, attributes['oneuptime.llm.budget.id'] AS budget, value, attributes, metricPointType, primaryEntityType FROM MetricItemV3 WHERE projectId = ",
    );
    statement.push_param(ChParamType::String, project_id.to_string());
    statement.push_sql(" AND name IN (");
    statement.push_param(ChParamType::String, LLM_BUDGET_SPEND_METRIC_NAME);
    statement.push_sql(", ");
    statement.push_param(ChParamType::String, LLM_BUDGET_PERCENT_METRIC_NAME);
    statement.push_sql(") ORDER BY name, budget");
    let rows = clickhouse
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    let mut gauges = Vec::new();
    for row in rows {
        assert_eq!(row["metricPointType"], "Gauge");
        assert_eq!(row["primaryEntityType"], "OpenTelemetry");
        gauges.push((
            row["name"].as_str().unwrap_or_default().to_string(),
            row["budget"].as_str().unwrap_or_default().to_string(),
            row["value"].as_f64().unwrap_or(f64::NAN),
            row["attributes"].as_object().cloned().unwrap_or_default(),
        ));
    }
    Ok(gauges)
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|actual| (actual - expected).abs() < 1e-9)
}

#[tokio::test]
async fn each_budget_counts_its_scope_s_calls_once_and_its_metrics_as_a_counter_counts(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(clickhouse.clone());

    let now = Utc::now();
    let day_start = utc_day_start(now);
    // Every call and point lands today, in order, however soon after midnight this runs.
    let t0 = day_start + (now - day_start) / 2;
    let at = |micros: i64| t0 + Duration::microseconds(micros);

    // Project 1: an app that sends its calls, and a coding tool that sends only metrics.
    let project = seed_project(&pool).await?;
    let chat = seed_service(&pool, project, "chat").await?;
    let laptop = seed_service(&pool, project, "laptop").await?;
    let mut calls = vec![
        // An agent run repeats the cost of the call made inside it: counted once.
        call(Call {
            project_id: project,
            service_id: chat,
            trace: "t-run",
            span: "run",
            parent: None,
            kind: "agent",
            system: "openai",
            model: "gpt-4o",
            cost: 0.5,
            start: at(0),
            end: at(100),
        }),
        call(Call {
            project_id: project,
            service_id: chat,
            trace: "t-run",
            span: "inside-run",
            parent: Some("step"),
            kind: "answer",
            system: "openai",
            model: "gpt-4o",
            cost: 0.5,
            start: at(10),
            end: at(50),
        }),
        // A wrapper span repeats its child call's cost: counted once.
        call(Call {
            project_id: project,
            service_id: chat,
            trace: "t-wrap",
            span: "wrapper",
            parent: None,
            kind: "answer",
            system: "anthropic",
            model: "claude-sonnet-4",
            cost: 1.0,
            start: at(200),
            end: at(300),
        }),
        call(Call {
            project_id: project,
            service_id: chat,
            trace: "t-wrap",
            span: "child",
            parent: Some("wrapper"),
            kind: "answer",
            system: "anthropic",
            model: "claude-sonnet-4",
            cost: 1.0,
            start: at(210),
            end: at(290),
        }),
        // Stored under Azure OpenAI's old spelling.
        call(Call {
            project_id: project,
            service_id: chat,
            trace: "t-azure",
            span: "azure",
            parent: None,
            kind: "answer",
            system: "az.ai.openai",
            model: "gpt-4o",
            cost: 0.25,
            start: at(400),
            end: at(450),
        }),
    ];
    // Yesterday's call is not today's spend.
    calls.push(call(Call {
        project_id: project,
        service_id: chat,
        trace: "t-yesterday",
        span: "yesterday",
        parent: None,
        kind: "answer",
        system: "openai",
        model: "gpt-4o",
        cost: 100.0,
        start: day_start - Duration::hours(1),
        end: day_start - Duration::hours(1) + Duration::seconds(1),
    }));

    // Claude Code's running cost, cumulative, restarted at 1.0: 2 + 1 + 1 = 4.
    let series_start = at(-500);
    let mut points: Vec<Value> = [(2.0, 600), (3.0, 700), (1.0, 800)]
        .into_iter()
        .map(|(value, micros)| {
            point(Point {
                project_id: project,
                service_id: laptop,
                name: "claude_code.cost.usage",
                temporality: "Cumulative",
                value,
                at: at(micros),
                series_start,
                attributes: json!({"session.id": "s-1"}),
            })
        })
        .collect();
    // Codex's turns, in millionths of a USD: 0.75.
    for (value, micros) in [(500_000.0, 900), (250_000.0, 950)] {
        points.push(point(Point {
            project_id: project,
            service_id: laptop,
            name: "codex.turn.cost_microusd",
            temporality: "Delta",
            value,
            at: at(micros),
            series_start: at(micros - 10),
            attributes: json!({}),
        }));
    }
    // The app's own cost metric: its calls already count it.
    points.push(point(Point {
        project_id: project,
        service_id: chat,
        name: "gen_ai.client.cost",
        temporality: "Delta",
        value: 9.0,
        at: at(1_000),
        series_start: at(990),
        attributes: json!({"gen_ai.system": "openai"}),
    }));

    let everything = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Everything",
            daily: 10.0,
            ..BudgetSeed::default()
        },
    )
    .await?;
    let azure_chat = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Azure chat",
            daily: 1.0,
            service_id: Some(chat),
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
    let disabled = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Disabled",
            daily: 10.0,
            disabled: true,
            ..BudgetSeed::default()
        },
    )
    .await?;
    let no_amount = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "No amount",
            daily: 0.0,
            ..BudgetSeed::default()
        },
    )
    .await?;

    // Project 2: one budget on a model, read narrowed to it.
    let other = seed_project(&pool).await?;
    let agent = seed_service(&pool, other, "agent").await?;
    let cli = seed_service(&pool, other, "cli").await?;
    for (span, model, cost) in [("sonnet", "claude-sonnet-4", 0.5), ("gpt", "gpt-4o", 3.0)] {
        calls.push(call(Call {
            project_id: other,
            service_id: agent,
            trace: span,
            span,
            parent: None,
            kind: "answer",
            system: "anthropic",
            model,
            cost,
            start: at(100),
            end: at(200),
        }));
    }
    for (model, value) in [("claude-sonnet-4", 0.7), ("claude-opus-4", 5.0)] {
        points.push(point(Point {
            project_id: other,
            service_id: cli,
            name: "claude_code.cost.usage",
            temporality: "Delta",
            value,
            at: at(300),
            series_start: at(290),
            attributes: json!({"model": model}),
        }));
    }
    let sonnet = seed_budget(
        &pool,
        other,
        BudgetSeed {
            name: "Sonnet",
            daily: 2.0,
            llm_model: Some("claude-sonnet-4"),
            ..BudgetSeed::default()
        },
    )
    .await?;

    insert(&clickhouse, "SpanItemV3", &calls).await?;
    insert(&clickhouse, "MetricItemV3", &points).await?;

    let told = ToldWorkflows::install(&pool);
    let result = run_job(&deps, LLM_COST_BUDGETS_JOB_NAME, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 4, "{}", result.summary);
    assert_eq!(result.summary, "evaluated 4 LLM cost budget(s)");

    // The chat app's calls (0.5 + 1.0 + 0.25) and the laptop's metrics (4.0 + 0.75).
    let (spend, evaluated_at) = stamp(&pool, everything).await?;
    assert!(close(spend, 6.5), "{spend:?}");
    assert!(evaluated_at.is_some_and(|at| at >= now));
    let (spend, _) = stamp(&pool, azure_chat).await?;
    assert!(close(spend, 0.25), "{spend:?}");
    // The calls on Sonnet (0.5) and the CLI's points on it (0.7).
    let (spend, _) = stamp(&pool, sonnet).await?;
    assert!(close(spend, 1.2), "{spend:?}");
    // The provider accounts billed nothing today: their bill is read, and it is 0. The calls'
    // own cost metrics are never counted as their bill.
    let (spend, evaluated_at) = stamp(&pool, provider_bill).await?;
    assert!(close(spend, 0.0), "{spend:?}");
    assert!(evaluated_at.is_some_and(|at| at >= now));
    // Nor one of a budget that is off or has no amount.
    for untouched in [disabled, no_amount] {
        assert_eq!(stamp(&pool, untouched).await?, (None, None));
    }
    // The workflows that wait for a budget heard of its spend, once each.
    let told = told.updated("LlmCostBudget");
    assert_eq!(told.len(), 4, "{told:?}");
    for (budget, spend) in [(everything, 6.5), (azure_chat, 0.25), (sonnet, 1.2)] {
        let heard = (told.iter()).find(|(id, _)| *id == budget.to_string());
        let (_, columns) = heard.ok_or("a budget nobody heard of")?;
        // A stored amount reads as its digits.
        let amount = &columns["currentDaySpendInUSD"];
        let amount = (amount.as_f64()).or_else(|| amount.as_str()?.parse().ok());
        assert!(close(amount, spend), "{columns}");
    }

    let published = gauges(&clickhouse, project).await?;
    let mut by_budget: Vec<(String, String, f64)> = published
        .iter()
        .map(|(name, budget, value, _)| (name.clone(), budget.clone(), *value))
        .collect();
    let mut expected = [
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            everything.to_string(),
            65.0,
        ),
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            azure_chat.to_string(),
            25.0,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            everything.to_string(),
            6.5,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            azure_chat.to_string(),
            0.25,
        ),
        (
            LLM_BUDGET_PERCENT_METRIC_NAME.to_string(),
            provider_bill.to_string(),
            0.0,
        ),
        (
            LLM_BUDGET_SPEND_METRIC_NAME.to_string(),
            provider_bill.to_string(),
            0.0,
        ),
    ];
    by_budget.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    expected.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    assert_eq!(by_budget.len(), expected.len(), "{published:?}");
    for (actual, expected) in by_budget.iter().zip(&expected) {
        assert_eq!((&actual.0, &actual.1), (&expected.0, &expected.1));
        assert!((actual.2 - expected.2).abs() < 1e-9, "{actual:?}");
    }
    for (_, budget, _, attributes) in &published {
        let attribute = |key: &str| attributes.get(key).and_then(Value::as_str);
        if *budget == azure_chat.to_string() {
            assert_eq!(attribute(LLM_BUDGET_NAME_ATTRIBUTE), Some("Azure chat"));
            assert_eq!(
                attribute(LLM_BUDGET_SERVICE_ID_ATTRIBUTE),
                Some(chat.to_string().as_str())
            );
            assert_eq!(
                attribute(LLM_BUDGET_PROVIDER_ATTRIBUTE),
                Some("azure.ai.openai")
            );
        } else {
            let mut keys: Vec<String> = attributes.keys().cloned().collect();
            keys.sort();
            assert_eq!(
                keys,
                vec![
                    LLM_BUDGET_ID_ATTRIBUTE.to_string(),
                    LLM_BUDGET_NAME_ATTRIBUTE.to_string()
                ]
            );
        }
    }
    let published = gauges(&clickhouse, other).await?;
    assert_eq!(published.len(), 2, "{published:?}");
    for (name, budget, value, attributes) in &published {
        assert_eq!(*budget, sonnet.to_string());
        assert_eq!(
            attributes
                .get(LLM_BUDGET_MODEL_ATTRIBUTE)
                .and_then(Value::as_str),
            Some("claude-sonnet-4")
        );
        let expected = if name == LLM_BUDGET_SPEND_METRIC_NAME {
            1.2
        } else {
            60.0
        };
        assert!((value - expected).abs() < 1e-9, "{name}: {value}");
    }

    // The two names are in the project's metric picker, with their units.
    let registered: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "name", "unit" FROM "MetricType"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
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

/// The provider a call is filed under as it arrives.
fn provider_on_arrival(reported: &str, address: &str) -> String {
    let attributes = [
        ("gen_ai.system", reported),
        ("server.address", address),
        ("gen_ai.request.model", "gpt-5"),
    ]
    .map(|(key, value)| KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.to_string()),
    });
    let span = OtlpSpan {
        attributes: attributes.to_vec(),
        ..OtlpSpan::default()
    };
    let context = RowMaterializeContext {
        project_id: String::new(),
        primary_entity_id: String::new(),
        primary_entity_type: "Service".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: Utc::now(),
    };
    let mut row = span_to_row(&span, None, None, &context);
    LlmModelPriceService::enrich_span(&mut row, &LlmPriceOverrides::default());
    row.llm_system.unwrap_or_default()
}

#[tokio::test]
async fn a_budget_counts_the_calls_that_went_to_its_provider() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(clickhouse.clone());
    let project = seed_project(&pool).await?;
    let chat = seed_service(&pool, project, "chat").await?;
    let now = Utc::now();
    let today = utc_day_start(now) + (now - utc_day_start(now)) / 2;

    let calls: Vec<Value> = [
        ("openai", "x.cognitiveservices.azure.com", 1.0),
        ("openai", "api.openai.com", 2.0),
        ("anthropic", "x.services.ai.azure.com", 4.0),
        ("MyGateway", "gateway.example.com", 8.0),
    ]
    .into_iter()
    .map(|(reported, address, cost)| {
        call(Call {
            project_id: project,
            service_id: chat,
            trace: address,
            span: address,
            parent: None,
            kind: "answer",
            system: &provider_on_arrival(reported, address),
            model: "gpt-5",
            cost,
            start: today,
            end: today,
        })
    })
    .collect();
    insert(&clickhouse, "SpanItemV3", &calls).await?;

    let mut budgets = Vec::new();
    for (provider, spend) in [
        ("azure.ai.openai", 1.0),
        ("openai", 2.0),
        ("anthropic", 4.0),
        ("MyGateway", 8.0),
    ] {
        let seed = BudgetSeed {
            name: provider,
            daily: 50.0,
            llm_system: Some(provider),
            ..BudgetSeed::default()
        };
        budgets.push((provider, seed_budget(&pool, project, seed).await?, spend));
    }
    run_job(&deps, LLM_COST_BUDGETS_JOB_NAME, JobDeadline::none()).await?;
    for (provider, budget, expected) in budgets {
        let (spend, _) = stamp(&pool, budget).await?;
        assert!(close(spend, expected), "{provider}: {spend:?}");
    }
    Ok(())
}

#[tokio::test]
async fn without_clickhouse_no_budget_is_stamped_and_the_run_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = seed_project(&pool).await?;

    // A budget on the provider accounts reads their bill from ClickHouse too: without it,
    // nothing is stamped, and the run says why.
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
    let everything = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Everything",
            daily: 10.0,
            ..BudgetSeed::default()
        },
    )
    .await?;
    let refused = run_job_failing(&deps, LLM_COST_BUDGETS_JOB_NAME).await?;
    assert_eq!(
        refused.to_string(),
        "job failed: Llm:EvaluateLlmCostBudgets reads the LLM telemetry from ClickHouse, which this process was not given; none of the 2 budget(s) was evaluated."
    );
    for budget in [provider_bill, everything] {
        assert_eq!(stamp(&pool, budget).await?, (None, None));
    }
    Ok(())
}

#[tokio::test]
async fn a_run_past_its_deadline_starts_no_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(clickhouse);
    let project = seed_project(&pool).await?;
    let everything = seed_budget(
        &pool,
        project,
        BudgetSeed {
            name: "Everything",
            daily: 10.0,
            ..BudgetSeed::default()
        },
    )
    .await?;

    let deadline = JobDeadline::none();
    deadline.end(DeadlineReason::Timeout("the run's time limit".to_string()));
    let result = run_job(&deps, LLM_COST_BUDGETS_JOB_NAME, deadline).await?;
    assert_eq!(result.records_processed, 0);
    assert_eq!(
        result.summary,
        "evaluated 0 LLM cost budget(s); 1 not reached before the run's time ran out; the next run starts with them"
    );
    assert_eq!(stamp(&pool, everything).await?, (None, None));

    // The next run evaluates it: nothing spent today is a spend of 0 that was measured.
    let result = run_job(&deps, LLM_COST_BUDGETS_JOB_NAME, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1);
    let (spend, evaluated_at) = stamp(&pool, everything).await?;
    assert!(close(spend, 0.0), "{spend:?}");
    assert!(evaluated_at.is_some());
    Ok(())
}
