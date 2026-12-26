//! Live PostgreSQL (+ ClickHouse) tests of `CloudBudget`'s hooks (Node's `CloudBudgetService`,
//! #14524): a budget is checked and tidied as it is written - amount, currency, thresholds,
//! fiscal month, scope, period and plan - and checked against what its scope costs right after,
//! through a `Cloud:EvaluateCloudBudgets` run queued for it alone.

use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::{
    find_table, testing::fresh_pool, DeleteBy, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::cloud_budgets::evaluator::EVALUATE_BUDGETS_JOB;
use ou_domain_core::cloud_budgets::hooks::{
    CloudBudgetHooks, AMOUNT_ERROR, FILTER_ERROR, MONTHLY_PLAN_ERROR,
};
use ou_jobs::PgJobQueue;
use ou_testkit::or_skip;
use ou_workers::catalog::find_job_spec;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

fn hooked(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    hooks.register_additional("CloudBudget", Arc::new(CloudBudgetHooks))?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

fn data(pairs: Value) -> Map<String, Value> {
    pairs.as_object().cloned().unwrap_or_default()
}

async fn seed(pool: &PgPool) -> Result<(Uuid, Uuid), AnyError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
    )
    .bind(project)
    .bind(format!("p-{}", project.simple()))
    .execute(pool)
    .await?;
    let account = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
           VALUES ($1, 1, $2, 'web', 'aws', '123456789012')"#,
    )
    .bind(account)
    .bind(project)
    .execute(pool)
    .await?;
    Ok((project, account))
}

async fn stored(pool: &PgPool, id: Uuid) -> Result<Value, AnyError> {
    let row = sqlx::query(
        r#"SELECT "monthlyAmount"::float8 AS "amount", "currency", "alertThresholds", "scope",
                  "cloudAccountId"::text AS "account", "filterRules", "period", "planSplit",
                  "monthlyPlan",
                  "fiscalYearStartMonth", "unusualDayThreshold"::float8 AS "unusualDay",
                  "unusualDayThresholdUnit", "lastCheckedAt" IS NOT NULL AS "checked"
           FROM "CloudBudget" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok(json!({
        "amount": row.try_get::<Option<f64>, _>("amount")?,
        "currency": row.try_get::<Option<String>, _>("currency")?,
        "thresholds": row.try_get::<Option<String>, _>("alertThresholds")?,
        "scope": row.try_get::<Option<String>, _>("scope")?,
        "account": row.try_get::<Option<String>, _>("account")?,
        "filterRules": row.try_get::<Option<Value>, _>("filterRules")?,
        "period": row.try_get::<Option<String>, _>("period")?,
        "planSplit": row.try_get::<Option<String>, _>("planSplit")?,
        "monthlyPlan": row.try_get::<Option<Value>, _>("monthlyPlan")?,
        "fiscalYearStartMonth": row.try_get::<Option<i32>, _>("fiscalYearStartMonth")?,
        "unusualDay": row.try_get::<Option<f64>, _>("unusualDay")?,
        "unusualDayUnit": row.try_get::<Option<String>, _>("unusualDayThresholdUnit")?,
        "checked": row.try_get::<bool, _>("checked")?,
    }))
}

/// The evaluations queued for a budget.
async fn queued_for(pool: &PgPool, budget: Uuid) -> Result<Vec<Value>, AnyError> {
    let rows = sqlx::query(r#"SELECT "payload" FROM "ou_jobs" WHERE "payload"->>'jobName' = $1"#)
        .bind(EVALUATE_BUDGETS_JOB)
        .fetch_all(pool)
        .await?;
    let mut found = Vec::new();
    for row in rows {
        let payload: Value = row.try_get("payload")?;
        if payload["data"]["cloudBudgetId"] == json!(budget.to_string()) {
            found.push(payload);
        }
    }
    Ok(found)
}

/// A budget is written tidied - the amount a number, the currency upper case, the thresholds
/// whole percents lowest first, the scope its account says - and what does not read is refused
/// with what to fix. A change of scope clears what the old scope needed; a yearly plan by month
/// is the amount. Each write queues the budget's own check, and the check measures it.
#[tokio::test]
async fn a_budget_is_checked_and_tidied_as_it_is_written_and_measured_right_after() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, account) = seed(&pool).await?;
    let service = hooked(&pool)?;
    let table = find_table("CloudBudget").ok_or("CloudBudget is a table")?;
    let root = InteractionProps::root();

    // An account's budget, as a form posts it: the account as a relation, text for numbers.
    let created = service
        .create(
            table,
            data(json!({
                "projectId": project.to_string(),
                "name": "Web",
                "monthlyAmount": " 250 ",
                "currency": "eur",
                "alertThresholds": "100, 50%",
                "fiscalYearStartMonth": "4",
                "cloudAccount": {"_id": account.to_string()},
                "unusualDayThreshold": "150",
                "unusualDayThresholdUnit": "percent",
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let id = Uuid::parse_str(created["_id"].as_str().ok_or("an id")?)?;
    let budget = stored(&pool, id).await?;
    assert_eq!(budget["amount"], json!(250.0));
    assert_eq!(budget["currency"], "EUR");
    assert_eq!(budget["thresholds"], "50,100");
    assert_eq!(budget["scope"], "account");
    assert_eq!(budget["account"], json!(account.to_string()));
    assert_eq!(budget["period"], "month");
    assert_eq!(budget["planSplit"], "none");
    assert_eq!(budget["fiscalYearStartMonth"], 4);
    assert_eq!(budget["unusualDay"], json!(150.0));
    assert_eq!(budget["unusualDayUnit"], "percent");

    // Refused, with what to fix, and nothing written.
    for (sent, error) in [
        (json!({"monthlyAmount": "0"}), AMOUNT_ERROR.to_string()),
        (
            json!({"monthlyAmount": 10, "scope": "filter", "filterRules": []}),
            FILTER_ERROR.to_string(),
        ),
        (
            json!({"monthlyAmount": 10, "period": "year", "planSplit": "byMonth", "monthlyPlan": [1, 2]}),
            MONTHLY_PLAN_ERROR.to_string(),
        ),
    ] {
        let mut fields = data(sent);
        fields.insert("projectId".to_string(), json!(project.to_string()));
        fields.insert("name".to_string(), json!("Refused"));
        let refused = service.create(table, fields, &root, Vec::new()).await;
        let message = refused.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(message.contains(&error), "{message}");
    }

    // A filter's rules are kept as they are read: values trimmed, none twice.
    let filtered = service
        .create(
            table,
            data(json!({
                "projectId": project.to_string(),
                "name": "Payments",
                "monthlyAmount": 20,
                "filterRules": [{"conditions": [
                    {"field": "tag", "operator": "is", "key": " team ", "values": [" payments ", "Payments"]},
                    {"field": "provider", "operator": "is", "values": ["AWS"], "note": "dropped"},
                ]}],
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let filtered = Uuid::parse_str(filtered["_id"].as_str().ok_or("an id")?)?;
    let budget = stored(&pool, filtered).await?;
    assert_eq!(budget["scope"], "filter");
    assert_eq!(
        budget["filterRules"],
        json!([{"conditions": [
            {"field": "tag", "operator": "is", "key": "team", "values": ["payments"]},
            {"field": "provider", "operator": "is", "values": ["aws"]},
        ]}])
    );

    // A yearly plan by month: its total is the year's amount.
    let plan = [
        10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0, 110.0, 120.0,
    ];
    let yearly = service
        .create(
            table,
            data(json!({
                "projectId": project.to_string(),
                "name": "Year",
                "monthlyAmount": 1,
                "period": "year",
                "planSplit": "byMonth",
                "monthlyPlan": plan,
            })),
            &root,
            Vec::new(),
        )
        .await?
        .record;
    let yearly = Uuid::parse_str(yearly["_id"].as_str().ok_or("an id")?)?;
    let year = stored(&pool, yearly).await?;
    assert_eq!(year["scope"], "allAccounts");
    assert_eq!(year["amount"], json!(780.0));
    assert_eq!(year["planSplit"], "byMonth");

    // A change of scope clears the account; a quarter is never split, its typed months kept.
    service
        .update_one_by_id(
            table,
            id,
            data(json!({"scope": "allAccounts"})),
            None,
            &root,
        )
        .await?;
    let budget = stored(&pool, id).await?;
    assert_eq!(budget["scope"], "allAccounts");
    assert_eq!(budget["account"], Value::Null);
    service
        .update_one_by_id(
            table,
            yearly,
            data(json!({"period": "quarter"})),
            None,
            &root,
        )
        .await?;
    let year = stored(&pool, yearly).await?;
    assert_eq!(year["period"], "quarter");
    assert_eq!(year["planSplit"], "none");
    assert_eq!(year["monthlyPlan"], json!(plan));

    // Each write queued the budget's own check - the second one too, made while the first
    // check still waited - and the check measures it.
    let queued = queued_for(&pool, id).await?;
    assert_eq!(queued.len(), 2, "{queued:?}");
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(hooked(&pool)?), cache.clone())
        .with_pubsub(cache)
        .with_clickhouse(clickhouse);
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, &deps);
    ou_domain_core::register_executors(&mut registry, &deps);
    let spec = find_job_spec(EVALUATE_BUDGETS_JOB, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        EVALUATE_BUDGETS_JOB,
        spec.queue,
        queued[0].clone(),
        JobDeadline::none(),
    );
    let ran = registry
        .resolve(spec)
        .execute(spec, &ctx)
        .await
        .map_err(|error| format!("{error:?}"))?;
    assert_eq!(stub.execution_count(EVALUATE_BUDGETS_JOB), 0);
    assert_eq!(ran.records_processed, 1, "{}", ran.summary);
    assert_eq!(stored(&pool, id).await?["checked"], true);
    assert_eq!(
        stored(&pool, yearly).await?["checked"],
        false,
        "only the budget the run names is checked"
    );

    // Its delete queues one more, which resolves the alerts that it raised.
    service.delete_by(table, DeleteBy::by_id(id, root)).await?;
    let queued = queued_for(&pool, id).await?;
    assert_eq!(queued.len(), 3, "{queued:?}");
    Ok(())
}
