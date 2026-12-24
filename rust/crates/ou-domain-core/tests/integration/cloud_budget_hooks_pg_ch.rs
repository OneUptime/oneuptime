//! Live PostgreSQL (+ ClickHouse) tests of `CloudBudget`'s hooks (Node's `CloudBudgetService`,
//! #14524): a budget is checked and tidied as it is written - amount, currency, thresholds,
//! fiscal month, scope, period and plan - and checked against what its scope costs right after,
//! through a `Cloud:EvaluateCloudBudgets` run queued for it alone. What an update leaves out
//! stays as it is saved, for each budget it reaches.

use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_pg::{
    find_table, testing::fresh_pool, DeleteBy, InteractionProps, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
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
                  "cloudAccountId"::text AS "account", "cloudCostGroupId"::text AS "costGroup",
                  "filterRules", "period", "planSplit",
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
        "costGroup": row.try_get::<Option<String>, _>("costGroup")?,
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

/// A cost group of the project, in a cost view of its own.
async fn seed_cost_group(pool: &PgPool, project: Uuid) -> Result<Uuid, AnyError> {
    let (view, group) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "CloudCostView" ("_id", "version", "projectId", "name")
           VALUES ($1, 1, $2, 'Teams')"#,
    )
    .bind(view)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudCostGroup" ("_id", "version", "projectId", "cloudCostViewId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Payments', 1)"#,
    )
    .bind(group)
    .bind(project)
    .bind(view)
    .execute(pool)
    .await?;
    Ok(group)
}

/// The budgets of a project, written through the hooks as the API writes them.
struct Budgets {
    pool: PgPool,
    service: PgService,
    project: Uuid,
}

impl Budgets {
    async fn create(&self, fields: Value) -> Result<Uuid, AnyError> {
        let mut fields = data(fields);
        fields.insert("projectId".to_string(), json!(self.project.to_string()));
        fields.insert("name".to_string(), json!("Budget"));
        fields.insert("monthlyAmount".to_string(), json!(100));
        let table = find_table("CloudBudget").ok_or("CloudBudget is a table")?;
        let created = self
            .service
            .create(table, fields, &InteractionProps::root(), Vec::new())
            .await?
            .record;
        Ok(Uuid::parse_str(created["_id"].as_str().ok_or("an id")?)?)
    }

    /// Updates the budgets of `ids` at once, and what the update is refused with.
    async fn update(&self, ids: &[Uuid], fields: Value) -> Result<Option<String>, AnyError> {
        let table = find_table("CloudBudget").ok_or("CloudBudget is a table")?;
        let ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
        let update = UpdateBy::new(
            data(json!({ "_id": { "_type": "Includes", "value": ids } })),
            data(fields),
            InteractionProps::root(),
        );
        Ok(match self.service.update_by(table, update).await {
            Ok(_) => None,
            Err(error) => Some(error.to_string()),
        })
    }

    /// `columns` of a budget, as they are saved.
    async fn read<const N: usize>(&self, id: Uuid, columns: [&str; N]) -> Result<Value, AnyError> {
        let budget = stored(&self.pool, id).await?;
        Ok(json!(columns
            .map(|column| budget[column].clone())
            .into_iter()
            .collect::<Vec<_>>()))
    }
}

/// A threshold that is changed alone stays in its unit, and a unit that is changed alone keeps
/// the threshold, or the update is refused and nothing is written. The Dashboard's form sends
/// both.
#[tokio::test]
async fn an_unusual_days_threshold_and_its_unit_are_kept_when_one_is_changed_alone() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, _) = seed(&pool).await?;
    let service = hooked(&pool)?;
    let budgets = Budgets {
        pool,
        service,
        project,
    };
    // As the form of a new budget is sent with nothing typed, and as an edited one is.
    let id = budgets
        .create(json!({ "unusualDayThresholdUnit": "amount" }))
        .await?;
    const COLUMNS: [&str; 2] = ["unusualDay", "unusualDayUnit"];
    let form = |threshold: Value, unit: Value| {
        json!({
            "scope": "allAccounts",
            "cloudAccountId": null,
            "cloudCostGroupId": null,
            "filterRules": null,
            "unusualDayThreshold": threshold,
            "unusualDayThresholdUnit": unit,
        })
    };
    let must_be = "An unusual day's threshold must be a number greater than 0";
    for (sent, written, refusal) in [
        (json!({ "name": "Web" }), json!([null, null]), ""),
        (
            json!({ "unusualDayThresholdUnit": "percent" }),
            json!([null, null]),
            must_be,
        ),
        (
            form(json!("40"), json!("percent")),
            json!([40.0, "percent"]),
            "",
        ),
        (
            json!({ "unusualDayThreshold": 50 }),
            json!([50.0, "percent"]),
            "",
        ),
        (
            json!({ "unusualDayThreshold": 1001 }),
            json!([50.0, "percent"]),
            must_be,
        ),
        (
            json!({ "unusualDayThresholdUnit": null }),
            json!([50.0, "percent"]),
            "Say what the unusual day's threshold is",
        ),
        (
            json!({ "unusualDayThresholdUnit": "amount" }),
            json!([50.0, "amount"]),
            "",
        ),
        (
            json!({ "unusualDayThreshold": 5000 }),
            json!([5000.0, "amount"]),
            "",
        ),
        (
            json!({ "unusualDayThresholdUnit": "percent" }),
            json!([5000.0, "amount"]),
            must_be,
        ),
        (form(json!(""), json!("amount")), json!([null, null]), ""),
        (
            form(json!(30), json!("percent")),
            json!([30.0, "percent"]),
            "",
        ),
        (
            json!({ "unusualDayThreshold": null }),
            json!([null, null]),
            "",
        ),
    ] {
        let refused = budgets.update(&[id], sent.clone()).await?;
        assert_eq!(
            refused.is_some(),
            !refusal.is_empty(),
            "{sent}: {refused:?}"
        );
        assert!(refused.unwrap_or_default().contains(refusal), "{sent}");
        assert_eq!(budgets.read(id, COLUMNS).await?, written, "{sent}");
    }
    Ok(())
}

/// A budget that is given an account, a cost group or a filter counts it, whatever it counted
/// before, and nothing else.
#[tokio::test]
async fn a_budget_counts_the_account_the_cost_group_or_the_filter_it_is_given() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, account) = seed(&pool).await?;
    let group = seed_cost_group(&pool, project).await?;
    let service = hooked(&pool)?;
    let budgets = Budgets {
        pool,
        service,
        project,
    };
    let filter =
        json!([{ "conditions": [{ "field": "provider", "operator": "is", "values": ["aws"] }] }]);
    let given = [
        (
            json!({ "cloudAccountId": account.to_string() }),
            json!(["account", account.to_string(), null, null]),
        ),
        (
            json!({ "cloudCostGroup": { "_id": group.to_string() } }),
            json!(["costGroup", null, group.to_string(), null]),
        ),
        (
            json!({ "filterRules": filter }),
            json!(["filter", null, null, filter]),
        ),
        (
            json!({ "scope": "allAccounts" }),
            json!(["allAccounts", null, null, null]),
        ),
    ];
    const COLUMNS: [&str; 4] = ["scope", "account", "costGroup", "filterRules"];
    for (before, counted) in &given {
        for (sent, written) in &given {
            let id = budgets.create(before.clone()).await?;
            assert_eq!(&budgets.read(id, COLUMNS).await?, counted, "{before}");
            assert_eq!(budgets.update(&[id], sent.clone()).await?, None);
            assert_eq!(
                &budgets.read(id, COLUMNS).await?,
                written,
                "{sent} over {before}"
            );
        }
    }
    Ok(())
}

/// One update of several budgets leaves each what it is besides, and is refused where one
/// value would have to go for all of them.
#[tokio::test]
async fn an_update_of_several_budgets_leaves_each_its_own() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (project, account) = seed(&pool).await?;
    let service = hooked(&pool)?;
    let budgets = Budgets {
        pool,
        service,
        project,
    };
    const COLUMNS: [&str; 6] = [
        "scope",
        "account",
        "period",
        "planSplit",
        "unusualDay",
        "unusualDayUnit",
    ];
    let of_all = budgets
        .create(json!({
            "period": "year",
            "planSplit": "equal",
            "unusualDayThreshold": 40,
            "unusualDayThresholdUnit": "percent",
        }))
        .await?;
    let of_account = budgets
        .create(json!({
            "cloudAccountId": account.to_string(),
            "unusualDayThreshold": 40,
        }))
        .await?;
    let both = [of_all, of_account];
    let sent = json!({ "period": "quarter", "unusualDayThreshold": 60 });
    assert_eq!(budgets.update(&both, sent).await?, None);
    let first = json!(["allAccounts", null, "quarter", "none", 60.0, "percent"]);
    let second = json!([
        "account",
        account.to_string(),
        "quarter",
        "none",
        60.0,
        "amount"
    ]);
    assert_eq!(budgets.read(of_all, COLUMNS).await?, first);
    assert_eq!(budgets.read(of_account, COLUMNS).await?, second);

    let without = budgets.create(json!({ "period": "year" })).await?;
    let refused = budgets
        .update(&[of_all, without], json!({ "unusualDayThreshold": 70 }))
        .await?
        .unwrap_or_default();
    assert!(refused.contains("Update them one at a time."), "{refused}");
    assert_eq!(budgets.read(of_all, COLUMNS).await?, first);
    assert_eq!(
        budgets.read(without, COLUMNS).await?,
        json!(["allAccounts", null, "year", "none", null, null])
    );
    Ok(())
}
