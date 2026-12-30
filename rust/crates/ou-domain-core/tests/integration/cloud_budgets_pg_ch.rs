//! Live PostgreSQL + ClickHouse tests of `Cloud:EvaluateCloudBudgets` and
//! `Cloud:EvaluateCloudCommitments` (#14468), run as the worker runs them - through the
//! registry `ou-workers` and `ou-domain-core` fill, with the alerts' own hooks:
//! - each budget counts its own scope (an account, a filter's rules, every account), its own
//!   period (month, quarter, year) and its own cost basis, read from `CloudCostV1`;
//! - a threshold raises an alert its people own and its on-call policies page, or, below
//!   100% with people who may read the budget, a notice told to them, which says when the budget
//!   raises an alert and whether it did (#20909);
//! - an alert of a window that is over is resolved, also when that fails at first, and the alerts
//!   of a commitment as well (#20127);
//! - the alerts of a budget that is deleted, turned off or has lost its cost group are resolved
//!   (#20301);
//! - a budget that is changed takes back what is not so of it any more, and tells it anew once it
//!   is (#20597), and so does a commitment whose alerts were off or that was to renew (#20600);
//! - a filter naming an App Platforms environment or app counts that environment's or app's
//!   costs (#14582), and a cost group's budget what the group is charged, its share of a
//!   shared group included (#14581);
//! - a cost that cannot be read fails the run and writes nothing;
//! - a commitment alerts as its end nears, at low use and at low coverage, and resolves
//!   them when they recover;
//! - while the server opens no alert by itself neither raises one, and both raise what still holds
//!   once it does again (#20674).

use chrono::{Datelike, Duration, NaiveDate, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::{fresh_pool, Outage};
use ou_db_pg::{
    find_table, CreateBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_core::cloud_budgets::commitments::EVALUATE_COMMITMENTS_JOB;
use ou_domain_core::cloud_budgets::evaluator::EVALUATE_BUDGETS_JOB;
use ou_domain_core::cloud_budgets::notices::{plan, NOTICE_EVENT_TYPE, NOTICE_KIND};
use ou_domain_core::cloud_costs::commitment_inventory::{
    write_commitments, CommitmentInventoryRead,
};
use ou_domain_core::cloud_costs::records::CostState;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::test_mail::TestMail;
use ou_testkit::or_skip;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::{notices_on_their_way, ExecutorDeps, WorkerRuntime};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// The stores a job is given, with the hooks the alerts are created and resolved through.
async fn deps_for(pool: &PgPool, clickhouse: Option<ClickHouseClient>) -> TestResult<ExecutorDeps> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(pool.clone(), Arc::new(service), cache.clone()).with_pubsub(cache);
    Ok(match clickhouse {
        Some(client) => deps.with_clickhouse(client),
        None => deps,
    })
}

/// The same server, as long as it is set to open no alert by itself.
fn opening_no_alert(deps: &ExecutorDeps) -> ExecutorDeps {
    let settings = [("DISABLE_AUTOMATIC_ALERT_CREATION", "true")];
    deps.clone().with_env(EnvSource::from_pairs(settings))
}

/// Runs `job_name` as the worker does: `ou-workers`' executors, then `ou-domain-core`'s,
/// which take the job over by name.
async fn run_job(
    deps: &ExecutorDeps,
    job_name: &str,
) -> TestResult<Result<JobExecutionResult, HandlerError>> {
    run_job_with(deps, job_name, json!({})).await
}

async fn run_job_with(
    deps: &ExecutorDeps,
    job_name: &str,
    payload: Value,
) -> TestResult<Result<JobExecutionResult, HandlerError>> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(job_name, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(job_name, spec.queue, payload, JobDeadline::none());
    let result = registry.resolve(spec).execute(spec, &ctx).await;
    assert_eq!(stub.execution_count(job_name), 0, "{job_name} ran the stub");
    Ok(result)
}

/// Runs the job that still has an alert to resolve, as the worker does: `None` where none waits.
async fn resolve_what_is_owed(
    deps: &ExecutorDeps,
) -> TestResult<Option<Result<JobExecutionResult, HandlerError>>> {
    let name = "Cloud:ResolveAlert";
    let payload: Option<Value> = sqlx::query_scalar(
        r#"SELECT "payload" FROM "ou_jobs"
           WHERE "status" = 'queued' AND "payload" ->> 'jobName' = $1"#,
    )
    .bind(name)
    .fetch_optional(&deps.pool)
    .await?;
    let Some(payload) = payload else {
        return Ok(None);
    };
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, deps);
    let mut jobs = registry.extra_jobs().iter().copied();
    let spec = jobs.find(|spec| spec.name == name).ok_or("no such job")?;
    let ctx = WorkerJobContext::new(name, spec.queue, payload, JobDeadline::none());
    Ok(Some(registry.resolve(spec).execute(spec, &ctx).await))
}

/// What a project holds before its budgets are checked.
#[derive(Debug, Clone, Copy)]
struct Project {
    id: Uuid,
    user_id: Uuid,
    resolved_state: Uuid,
    created_state: Uuid,
    policy_id: Uuid,
}

async fn seed_project(pool: &PgPool, name: &str) -> TestResult<Project> {
    let project = Project {
        id: Uuid::new_v4(),
        user_id: Uuid::new_v4(),
        resolved_state: Uuid::new_v4(),
        created_state: Uuid::new_v4(),
        policy_id: Uuid::new_v4(),
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(project.id)
    .bind(name)
    .bind(format!("p-{}", project.id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
           VALUES ($1, 1, $2, 'Finance Lead', $3)"#,
    )
    .bind(project.user_id)
    .bind(format!("finance-{}@acme.test", project.user_id.simple()))
    .bind(format!("u-{}", project.user_id.simple()))
    .execute(pool)
    .await?;
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Owners', $3)"#,
    )
    .bind(team_id)
    .bind(project.id)
    .bind(format!("t-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(team_id)
    .bind(project.user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(team_id)
    .execute(pool)
    .await?;
    for (id, name, order, is_created, is_resolved) in [
        (project.created_state, "Triggered", 1, true, false),
        (Uuid::new_v4(), "Acknowledged", 2, false, false),
        (project.resolved_state, "Resolved", 3, false, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project.id)
        .bind(name)
        .bind(order)
        .bind(is_created)
        .bind(name == "Acknowledged")
        .bind(is_resolved)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'High', $3, '#f97316', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(format!("s-{}", project.id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'FinOps on call', $3)"#,
    )
    .bind(project.policy_id)
    .bind(project.id)
    .bind(format!("ocp-{}", project.policy_id.simple()))
    .execute(pool)
    .await?;
    Ok(project)
}

async fn seed_account(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    account_id: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId")
           VALUES ($1, 1, $2, $3, 'aws', $4)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(account_id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An account of `project_id` whose cloud says that it cost 150 dollars this month.
async fn seed_account_of_150_dollars(pool: &PgPool, project_id: Uuid) -> TestResult {
    seed_account(pool, project_id, "web", "111111111111").await?;
    set_cost(pool, project_id, 150.0).await
}

/// The clouds say from now on that the project's account cost `dollars` this month.
async fn set_cost(pool: &PgPool, project_id: Uuid, dollars: f64) -> TestResult {
    set_cost_on_course(pool, project_id, dollars, dollars).await
}

/// The same, and that it is on course to cost `projected` by its end.
async fn set_cost_on_course(
    pool: &PgPool,
    project_id: Uuid,
    dollars: f64,
    projected: f64,
) -> TestResult {
    let summary = json!({
        "state": "reading", "currency": "USD", "monthToDate": dollars, "projectedMonth": projected,
        "readAt": Utc::now().to_rfc3339(),
    });
    sqlx::query(r#"UPDATE "CloudAccount" SET "costSummary" = $2 WHERE "projectId" = $1"#)
        .bind(project_id)
        .bind(summary)
        .execute(pool)
        .await?;
    Ok(())
}

/// A budget as a person saves it; what is not set is left as the column's default.
#[derive(Debug, Clone)]
struct NewBudget {
    name: &'static str,
    scope: &'static str,
    cloud_account_id: Option<Uuid>,
    cloud_cost_group_id: Option<Uuid>,
    filter_rules: Option<Value>,
    amount: f64,
    cost_basis: Option<&'static str>,
    period: &'static str,
    plan_split: &'static str,
    fiscal_year_start_month: i32,
    alert_thresholds: &'static str,
    alert_on_projection: bool,
    spent_this_month: Option<f64>,
    alert_state: Option<Value>,
    notify_users: Vec<Uuid>,
    on_call_policies: Vec<Uuid>,
}

impl NewBudget {
    fn new(name: &'static str, scope: &'static str, amount: f64) -> Self {
        Self {
            name,
            scope,
            cloud_account_id: None,
            cloud_cost_group_id: None,
            filter_rules: None,
            amount,
            cost_basis: None,
            period: "month",
            plan_split: "none",
            fiscal_year_start_month: 1,
            alert_thresholds: "80,100",
            alert_on_projection: false,
            spent_this_month: None,
            alert_state: None,
            notify_users: Vec::new(),
            on_call_policies: Vec::new(),
        }
    }
}

async fn seed_budget(pool: &PgPool, project_id: Uuid, budget: &NewBudget) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled", "scope",
               "cloudAccountId", "cloudCostGroupId", "filterRules", "monthlyAmount", "currency",
               "costBasis", "period", "fiscalYearStartMonth", "alertThresholds",
               "alertOnProjection", "alertOnAnomaly", "spentThisMonth", "alertState", "planSplit")
           VALUES ($1, 1, $2, $3, TRUE, $4, $5, $6, $7, $8::float8::numeric, 'USD', $9, $10, $11,
                   $15, $16, FALSE, $12::float8::numeric, $13, $14)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(budget.name)
    .bind(budget.scope)
    .bind(budget.cloud_account_id)
    .bind(budget.cloud_cost_group_id)
    .bind(&budget.filter_rules)
    .bind(budget.amount)
    .bind(budget.cost_basis)
    .bind(budget.period)
    .bind(budget.fiscal_year_start_month)
    .bind(budget.spent_this_month)
    .bind(&budget.alert_state)
    .bind(budget.plan_split)
    .bind(budget.alert_thresholds)
    .bind(budget.alert_on_projection)
    .execute(pool)
    .await?;
    for user in &budget.notify_users {
        sqlx::query(
            r#"INSERT INTO "CloudBudgetNotifyUser" ("cloudBudgetId", "userId") VALUES ($1, $2)"#,
        )
        .bind(id)
        .bind(user)
        .execute(pool)
        .await?;
    }
    for policy in &budget.on_call_policies {
        sqlx::query(
            r#"INSERT INTO "CloudBudgetOnCallDutyPolicy" ("cloudBudgetId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
        )
        .bind(id)
        .bind(policy)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

/// A budget's figures as its last check wrote them.
#[derive(Debug)]
struct Written {
    spent_this_month: Option<f64>,
    spent_this_period: Option<f64>,
    last_checked: bool,
    alert_state: Option<Value>,
    version: i32,
}

async fn written(pool: &PgPool, budget_id: Uuid) -> TestResult<Written> {
    let row = sqlx::query(
        r#"SELECT "spentThisMonth"::float8 AS "spentThisMonth", "spentThisPeriod"::float8 AS "spentThisPeriod",
                  "lastCheckedAt" IS NOT NULL AS "lastChecked", "alertState", "version"
           FROM "CloudBudget" WHERE "_id" = $1"#,
    )
    .bind(budget_id)
    .fetch_one(pool)
    .await?;
    Ok(Written {
        spent_this_month: row.try_get("spentThisMonth")?,
        spent_this_period: row.try_get("spentThisPeriod")?,
        last_checked: row.try_get("lastChecked")?,
        alert_state: row.try_get("alertState")?,
        version: row.try_get("version")?,
    })
}

/// The alerts raised of `fingerprint_prefix`, each with its fingerprint.
async fn alerts_of(
    pool: &PgPool,
    project_id: Uuid,
    fingerprint_prefix: &str,
) -> TestResult<Vec<(Uuid, String)>> {
    let rows = sqlx::query(
        r#"SELECT "_id", "seriesFingerprint" FROM "Alert"
           WHERE "projectId" = $1 AND "seriesFingerprint" LIKE $2 || '%' AND "deletedAt" IS NULL
           ORDER BY "seriesFingerprint""#,
    )
    .bind(project_id)
    .bind(fingerprint_prefix)
    .fetch_all(pool)
    .await?;
    let mut alerts = Vec::with_capacity(rows.len());
    for row in rows {
        alerts.push((
            row.try_get("_id")?,
            row.try_get::<Option<String>, _>("seriesFingerprint")?
                .unwrap_or_default(),
        ));
    }
    Ok(alerts)
}

/// Why the alert was resolved, as its timeline says it: `None` while it is open.
async fn why_resolved(pool: &PgPool, project: &Project, alert: Uuid) -> TestResult<Option<String>> {
    let state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert)
            .fetch_one(pool)
            .await?;
    let why: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline"
           WHERE "alertId" = $1 AND "alertStateId" = $2"#,
    )
    .bind(alert)
    .bind(project.resolved_state)
    .fetch_optional(pool)
    .await?;
    assert_eq!(state == Some(project.resolved_state), why.is_some());
    Ok(why)
}

/// The alerts of `fingerprint_prefix` that nobody has resolved.
async fn open_alerts_of(
    pool: &PgPool,
    project: &Project,
    fingerprint_prefix: &str,
) -> TestResult<Vec<(Uuid, String)>> {
    let mut open = Vec::new();
    for alert in alerts_of(pool, project.id, fingerprint_prefix).await? {
        if why_resolved(pool, project, alert.0).await?.is_none() {
            open.push(alert);
        }
    }
    Ok(open)
}

/// The notices of `budget` that were sent. One that tells a person again is another one.
async fn notices_of(pool: &PgPool, budget: Uuid) -> TestResult<Vec<Uuid>> {
    let sent = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "resourceId" = $2 AND "status" = 'Sent'"#,
    )
    .bind(NOTICE_KIND)
    .bind(budget)
    .fetch_all(pool)
    .await?;
    Ok(sent)
}

/// Changes `budget` by `set`, and checks it as its save has it checked.
async fn save_budget(deps: &ExecutorDeps, budget: Uuid, set: &str) -> TestResult {
    let write = format!(r#"UPDATE "CloudBudget" SET {set} WHERE "_id" = $1"#);
    sqlx::query(sqlx::AssertSqlSafe(write))
        .bind(budget)
        .execute(&deps.pool)
        .await?;
    let saved = json!({ "data": { "cloudBudgetId": budget.to_string() } });
    run_job_with(deps, EVALUATE_BUDGETS_JOB, saved).await??;
    Ok(())
}

fn close(actual: Option<f64>, expected: f64) -> bool {
    actual.is_some_and(|value| (value - expected).abs() < 0.005)
}

fn first_of_month(day: NaiveDate) -> TestResult<NaiveDate> {
    NaiveDate::from_ymd_opt(day.year(), day.month(), 1)
        .ok_or_else(|| "no first of the month".into())
}

/// One cost of `CloudCostV1Local`, in dollars.
#[allow(clippy::too_many_arguments)]
fn cost_row(
    project_id: Uuid,
    account: Uuid,
    day: NaiveDate,
    service: &str,
    billed: f64,
    amortized: f64,
    net: f64,
) -> Value {
    let day = format!("{} 00:00:00", day.format("%Y-%m-%d"));
    json!({
        "projectId": project_id.to_string(),
        "cloudAccountId": account.to_string(),
        "cloudConnectionId": "",
        "provider": "aws",
        "accountId": "123456789012",
        "day": day,
        "service": service,
        "region": "us-east-1",
        "resourceId": format!("arn:aws:ec2:us-east-1:123456789012:instance/{}", Uuid::new_v4().simple()),
        "cost": billed,
        "amortizedCost": amortized,
        "netCost": net,
        "currency": "USD",
        "costInUsd": billed,
        "amortizedCostInUsd": amortized,
        "netCostInUsd": net,
        "readAt": day,
        "tags": {},
        "_id": Uuid::new_v4().to_string(),
        "createdAt": day,
    })
}

async fn insert_costs(client: &ClickHouseClient, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    client
        .insert_json_each_row_bytes("CloudCostV1Local", body.as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn each_budget_counts_its_own_scope_period_and_basis_and_warns_at_its_thresholds(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool, "Acme").await?;
    let web = seed_account(&pool, project.id, "web", "111111111111").await?;
    let data = seed_account(&pool, project.id, "data", "222222222222").await?;
    let today = Utc::now().date_naive();
    let month_start = first_of_month(today)?;
    let last_month_start = first_of_month(month_start - Duration::days(1))?;
    let other_project = Uuid::new_v4();
    insert_costs(
        &clickhouse,
        &[
            cost_row(project.id, web, today, "Amazon EC2", 600.0, 500.0, 450.0),
            cost_row(project.id, web, today, "Amazon S3", 100.0, 100.0, 100.0),
            cost_row(
                project.id,
                data,
                today,
                "Amazon EC2",
                5000.0,
                5000.0,
                5000.0,
            ),
            cost_row(project.id, data, today, "Amazon S3", 50.0, 50.0, 50.0),
            cost_row(
                project.id,
                web,
                last_month_start,
                "Amazon EC2",
                300.0,
                300.0,
                300.0,
            ),
            cost_row(
                other_project,
                web,
                today,
                "Amazon EC2",
                99_999.0,
                99_999.0,
                99_999.0,
            ),
        ],
    )
    .await?;

    // A year from last month, of the web account, billed: 300 last month and 700 this month
    // pass its 100%, raising an alert its person owns and its on-call policy is paged by.
    let year = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            cloud_account_id: Some(web),
            cost_basis: Some("billed"),
            period: "year",
            fiscal_year_start_month: i32::try_from(last_month_start.month())?,
            notify_users: vec![project.user_id],
            on_call_policies: vec![project.policy_id],
            ..NewBudget::new("Web year", "account", 1000.0)
        },
    )
    .await?;
    // The web account's EC2, amortized: 500 of 600 passes 80%, which a person who may read
    // the budget is told of - no alert.
    let told = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(json!([{ "conditions": [
                { "field": "service", "operator": "is", "values": ["Amazon EC2"] },
                { "field": "account", "operator": "is", "values": [web.to_string()] }
            ]}])),
            cost_basis: Some("amortized"),
            notify_users: vec![project.user_id],
            ..NewBudget::new("Web EC2", "filter", 600.0)
        },
    )
    .await?;
    // Every account's S3, billed: 150 passes 100% with nobody to tell - an alert.
    let storage = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(json!([{ "conditions": [
                { "field": "service", "operator": "is", "values": ["Amazon S3"] }
            ]}])),
            cost_basis: Some("billed"),
            ..NewBudget::new("Storage", "filter", 100.0)
        },
    )
    .await?;
    // Every account this quarter, net: nowhere near its amount.
    let quarter = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            cost_basis: Some("net"),
            period: "quarter",
            ..NewBudget::new("Quarter", "allAccounts", 1_000_000.0)
        },
    )
    .await?;

    let deps = deps_for(&pool, Some(clickhouse.clone())).await?;
    let result = run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(result.records_processed, 4, "{}", result.summary);

    // The year: its own account, period and basis.
    let year_written = written(&pool, year).await?;
    assert!(
        close(year_written.spent_this_month, 700.0),
        "{year_written:?}"
    );
    assert!(
        close(year_written.spent_this_period, 1000.0),
        "{year_written:?}"
    );
    let year_key = format!("{}/12", last_month_start.format("%Y-%m"));
    let year_alerts = alerts_of(&pool, project.id, &format!("cloud-budget:{year}:")).await?;
    assert_eq!(
        year_alerts
            .iter()
            .map(|(_, f)| f.clone())
            .collect::<Vec<_>>(),
        vec![format!("cloud-budget:{year}:{year_key}:threshold-100")]
    );
    let (year_alert, _) = year_alerts.first().cloned().ok_or("the year's alert")?;
    let state = year_written
        .alert_state
        .clone()
        .ok_or("the year's alert state")?;
    assert_eq!(state["month"], json!(year_key));
    assert_eq!(state["thresholds"], json!([80, 100]));
    assert_eq!(state["alertIds"], json!([year_alert.to_string()]));
    let alert = sqlx::query(r#"SELECT "title", "description", "isCreatedAutomatically", "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
        .bind(year_alert)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        alert.try_get::<Option<Uuid>, _>("currentAlertStateId")?,
        Some(project.created_state)
    );
    assert_eq!(
        alert.try_get::<Option<bool>, _>("isCreatedAutomatically")?,
        Some(true)
    );
    let title: String = alert.try_get("title")?;
    assert!(title.contains("Web year"), "{title}");
    let owners: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AlertOwnerUser" WHERE "alertId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(year_alert)
    .bind(project.user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(owners, 1, "the budget's person owns its alert");
    let paged: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog" WHERE "triggeredByAlertId" = $1 AND "onCallDutyPolicyId" = $2"#,
    )
    .bind(year_alert)
    .bind(project.policy_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(paged, 1, "the budget's on-call policy is paged");

    // The filter told of 80%: a notice, no alert.
    let told_written = written(&pool, told).await?;
    assert!(
        close(told_written.spent_this_month, 500.0),
        "{told_written:?}"
    );
    assert!(
        alerts_of(&pool, project.id, &format!("cloud-budget:{told}:"))
            .await?
            .is_empty()
    );
    let month_key = today.format("%Y-%m").to_string();
    let occurrence = (today.year() * 100 + i32::try_from(today.month())?) * 10_000 + 80;
    let deliveries = sqlx::query(
        r#"SELECT "userId", "status", "occurrence" FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "resourceId" = $2"#,
    )
    .bind(NOTICE_KIND)
    .bind(told)
    .fetch_all(&pool)
    .await?;
    assert_eq!(deliveries.len(), 1);
    let delivery = deliveries.first().ok_or("the notice")?;
    assert_eq!(delivery.try_get::<Uuid, _>("userId")?, project.user_id);
    assert_eq!(delivery.try_get::<String, _>("status")?, "Sent");
    assert_eq!(delivery.try_get::<i32, _>("occurrence")?, occurrence);
    let setting: Option<bool> = sqlx::query_scalar(
        r#"SELECT "alertByEmail" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "userId" = $2 AND "eventType" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project.id)
    .bind(project.user_id)
    .bind(NOTICE_EVENT_TYPE)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(
        setting,
        Some(true),
        "the person's setting of the notices is seeded, by email"
    );
    let told_state = told_written
        .alert_state
        .clone()
        .ok_or("the filter's alert state")?;
    assert_eq!(told_state["month"], json!(month_key));
    assert_eq!(told_state["thresholds"], json!([80]));
    assert_eq!(told_state["alertIds"], json!([]));

    // Every account's S3: an alert nobody owns.
    let storage_written = written(&pool, storage).await?;
    assert!(
        close(storage_written.spent_this_month, 150.0),
        "{storage_written:?}"
    );
    assert_eq!(
        alerts_of(&pool, project.id, &format!("cloud-budget:{storage}:"))
            .await?
            .len(),
        1
    );

    // The quarter: every account, net, this quarter.
    let quarter_start_month = (today.month() - 1) / 3 * 3 + 1;
    let quarter_start =
        NaiveDate::from_ymd_opt(today.year(), quarter_start_month, 1).ok_or("quarter")?;
    let expected_quarter = if last_month_start >= quarter_start {
        5900.0
    } else {
        5600.0
    };
    let quarter_written = written(&pool, quarter).await?;
    assert!(
        close(quarter_written.spent_this_month, 5600.0),
        "{quarter_written:?}"
    );
    assert!(
        close(quarter_written.spent_this_period, expected_quarter),
        "{quarter_written:?}"
    );
    assert!(
        alerts_of(&pool, project.id, &format!("cloud-budget:{quarter}:"))
            .await?
            .is_empty()
    );

    // Checked again, nothing is raised or told twice.
    let again = run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(again.records_processed, 4);
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-budget:").await?.len(),
        2
    );
    let deliveries_again: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OwnerNotificationDelivery" WHERE "kind" = $1 AND "resourceId" = $2"#,
    )
    .bind(NOTICE_KIND)
    .bind(told)
    .fetch_one(&pool)
    .await?;
    assert_eq!(deliveries_again, 1);
    Ok(())
}

#[tokio::test]
async fn a_cost_that_cannot_be_read_fails_the_run_and_its_budget_is_not_written() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Unreadable").await?;
    // Nothing listens here: every read of costs fails.
    let unreachable = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let quarter = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            period: "quarter",
            spent_this_month: Some(420.5),
            ..NewBudget::new("Quarter", "allAccounts", 1000.0)
        },
    )
    .await?;
    let view_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "CloudCostView" ("_id", "version", "projectId", "name") VALUES ($1, 1, $2, 'Teams')"#)
        .bind(view_id)
        .bind(project.id)
        .execute(&pool)
        .await?;
    let group_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostGroup" ("_id", "version", "projectId", "cloudCostViewId", "name", "order")
           VALUES ($1, 1, $2, $3, 'Payments', 1)"#,
    )
    .bind(group_id)
    .bind(project.id)
    .bind(view_id)
    .execute(&pool)
    .await?;
    let group = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            cloud_cost_group_id: Some(group_id),
            ..NewBudget::new("Payments", "costGroup", 1000.0)
        },
    )
    .await?;
    // A month of every account is checked from the accounts' own summaries: it is written.
    let summary = seed_budget(
        &pool,
        project.id,
        &NewBudget::new("Summary", "allAccounts", 1000.0),
    )
    .await?;

    let deps = deps_for(&pool, Some(unreachable)).await?;
    let Err(HandlerError::Failed(message)) = run_job(&deps, EVALUATE_BUDGETS_JOB).await? else {
        return Err("a run that could not read a cost did not fail".into());
    };
    assert!(
        message.starts_with("2 cloud budget(s) could not be checked, and were left as their last check left them. Checked 1 "),
        "{message}"
    );
    assert!(
        message.contains(&format!("{quarter}: The budget's costs could not be read")),
        "{message}"
    );
    assert!(
        message.contains(&format!("{group}: The budget's costs could not be read")),
        "{message}"
    );

    for budget in [quarter, group] {
        let left = written(&pool, budget).await?;
        assert!(!left.last_checked, "{left:?}");
        assert_eq!(left.alert_state, None);
        assert_eq!(left.version, 1);
        assert_eq!(left.spent_this_period, None);
    }
    assert!(close(
        written(&pool, quarter).await?.spent_this_month,
        420.5
    ));
    let summary_written = written(&pool, summary).await?;
    assert!(summary_written.last_checked, "{summary_written:?}");
    assert!(close(summary_written.spent_this_month, 0.0));
    assert!(alerts_of(&pool, project.id, "cloud-budget:")
        .await?
        .is_empty());
    Ok(())
}

/// One App Platforms cost of `CloudCostV1Local`, in dollars, of account 123456789012.
fn platform_cost(
    project_id: Uuid,
    account: Uuid,
    day: NaiveDate,
    service: &str,
    region: &str,
    resource_id: &str,
    billed: f64,
) -> Value {
    let mut row = cost_row(project_id, account, day, service, billed, billed, billed);
    row["region"] = json!(region);
    row["resourceId"] = json!(resource_id);
    row
}

async fn seed_environment(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    platform: &str,
    region: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug",
               "resourceIdentifier", "cloudResourceKind", "cloudPlatform", "cloudProvider",
               "cloudAccountId", "cloudRegion")
           VALUES ($1, 1, $2, $3, $4, $4, 'environment', $5, 'aws', '123456789012', $6)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("env-{}", id.simple()))
    .bind(platform)
    .bind(region)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_filter_naming_an_environment_or_an_app_counts_their_costs() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool, "Platforms").await?;
    let web = seed_account(&pool, project.id, "web", "123456789012").await?;
    let today = Utc::now().date_naive();
    let runner =
        seed_environment(&pool, project.id, "Runner", "aws_app_runner", "us-east-1").await?;
    let ecs = seed_environment(&pool, project.id, "ECS", "aws_ecs", "eu-west-1").await?;
    let checkout = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudApp" ("_id", "version", "projectId", "cloudResourceId", "name", "appKey", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Checkout', 'checkout', NOW())"#,
    )
    .bind(checkout)
    .bind(project.id)
    .bind(runner)
    .execute(&pool)
    .await?;
    let checkout_arn = "arn:aws:apprunner:us-east-1:123456789012:service/checkout/0123";
    insert_costs(
        &clickhouse,
        &[
            platform_cost(
                project.id,
                web,
                today,
                "AWS App Runner",
                "us-east-1",
                checkout_arn,
                40.0,
            ),
            platform_cost(
                project.id,
                web,
                today,
                "AWS App Runner",
                "us-east-1",
                "arn:aws:apprunner:us-east-1:123456789012:service/other/0456",
                25.0,
            ),
            // The App Runner costs of another Region are no environment's.
            platform_cost(
                project.id,
                web,
                today,
                "AWS App Runner",
                "us-west-2",
                "arn:aws:apprunner:us-west-2:123456789012:service/checkout/0789",
                9.0,
            ),
            platform_cost(
                project.id,
                web,
                today,
                "Amazon Elastic Container Service",
                "eu-west-1",
                "",
                70.0,
            ),
            platform_cost(
                project.id,
                web,
                today,
                "Amazon EC2",
                "us-east-1",
                "i-0abc",
                1000.0,
            ),
        ],
    )
    .await?;
    let filter = |field: &str, id: Uuid| {
        json!([{"conditions": [
            {"field": field, "operator": "is", "values": [id.to_string().to_uppercase()]}
        ]}])
    };
    let runner_budget = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(filter("environment", runner)),
            ..NewBudget::new("Runner", "filter", 1000.0)
        },
    )
    .await?;
    let ecs_budget = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(filter("environment", ecs)),
            ..NewBudget::new("ECS", "filter", 1000.0)
        },
    )
    .await?;
    let app_budget = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(filter("app", checkout)),
            ..NewBudget::new("Checkout", "filter", 30.0)
        },
    )
    .await?;
    let not_app = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            filter_rules: Some(json!([{"conditions": [
                {"field": "app", "operator": "isNot", "values": [checkout.to_string()]},
                {"field": "service", "operator": "is", "values": ["AWS App Runner"]},
            ]}])),
            ..NewBudget::new("Not checkout", "filter", 1000.0)
        },
    )
    .await?;
    // Payments takes App Runner, and - the view's only group that is not shared - all of the
    // shared machines' costs.
    let view_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "CloudCostView" ("_id", "version", "projectId", "name") VALUES ($1, 1, $2, 'Teams')"#)
        .bind(view_id)
        .bind(project.id)
        .execute(&pool)
        .await?;
    let group_id = Uuid::new_v4();
    for (id, name, order, service, is_shared) in [
        (group_id, "Payments", 1, "AWS App Runner", false),
        (Uuid::new_v4(), "Machines", 2, "Amazon EC2", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudCostGroup" ("_id", "version", "projectId", "cloudCostViewId", "name", "order", "rules", "isShared")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
        )
        .bind(id)
        .bind(project.id)
        .bind(view_id)
        .bind(name)
        .bind(order)
        .bind(json!([{"conditions": [
            {"field": "service", "operator": "is", "values": [service]}
        ]}]))
        .bind(is_shared)
        .execute(&pool)
        .await?;
    }
    let group = seed_budget(
        &pool,
        project.id,
        &NewBudget {
            cloud_cost_group_id: Some(group_id),
            ..NewBudget::new("Payments", "costGroup", 1000.0)
        },
    )
    .await?;

    let deps = deps_for(&pool, Some(clickhouse.clone())).await?;
    let result = run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("the run failed: {err:?}"))?;
    assert_eq!(result.records_processed, 5, "{}", result.summary);

    let runner_written = written(&pool, runner_budget).await?;
    assert!(
        close(runner_written.spent_this_month, 65.0),
        "{runner_written:?}"
    );
    let ecs_written = written(&pool, ecs_budget).await?;
    assert!(close(ecs_written.spent_this_month, 70.0), "{ecs_written:?}");
    let app_written = written(&pool, app_budget).await?;
    assert!(close(app_written.spent_this_month, 40.0), "{app_written:?}");
    // The app's budget passed 100%: its alert is raised.
    assert_eq!(
        alerts_of(&pool, project.id, &format!("cloud-budget:{app_budget}:"))
            .await?
            .len(),
        1
    );
    let not_app_written = written(&pool, not_app).await?;
    assert!(
        close(not_app_written.spent_this_month, 34.0),
        "{not_app_written:?}"
    );
    // 40, 25 and 9 of App Runner, and the machines' 1000: past 100%, its alert says whose it is
    // and what cost the most of the group's own costs.
    let group_written = written(&pool, group).await?;
    assert!(
        close(group_written.spent_this_month, 1074.0),
        "{group_written:?}"
    );
    let alerts = alerts_of(&pool, project.id, &format!("cloud-budget:{group}:")).await?;
    assert_eq!(alerts.len(), 1, "{alerts:?}");
    let (said, cause): (String, String) =
        sqlx::query_as(r#"SELECT "description", "rootCause" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alerts[0].0)
            .fetch_one(&pool)
            .await?;
    assert!(said.contains("the Payments cost group"), "{said}");
    assert!(cause.contains("AWS App Runner ($74.00)"), "{cause}");
    Ok(())
}

/// A budget of every account whose last check was last month's, and the alert it has open.
async fn budget_of_last_month(deps: &ExecutorDeps, project: &Project) -> TestResult<(Uuid, Uuid)> {
    let today = Utc::now().date_naive();
    let last_month = first_of_month(first_of_month(today)? - Duration::days(1))?;
    budget_that_told(deps, project, &last_month.format("%Y-%m").to_string()).await
}

/// A budget of every account that passed 100% in the window called `window_key`, and the alert it
/// has open of it.
async fn budget_that_told(
    deps: &ExecutorDeps,
    project: &Project,
    window_key: &str,
) -> TestResult<(Uuid, Uuid)> {
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(project.id.to_string()));
    data.insert(
        "title".to_string(),
        json!("Cloud budget \"Summary\" passed 100%"),
    );
    data.insert(
        "alertSeverityId".to_string(),
        json!(sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "AlertSeverity" WHERE "projectId" = $1"#
        )
        .bind(project.id)
        .fetch_one(&deps.pool)
        .await?
        .to_string()),
    );
    let created = deps
        .service
        .create_with(
            find_table("Alert").ok_or("Alert")?,
            CreateBy::new(data, InteractionProps::root()),
        )
        .await?;
    let alert = created.record.get("_id").and_then(Value::as_str);
    let alert: Uuid = alert.ok_or("the alert's id")?.parse()?;
    let budget = seed_budget(
        &deps.pool,
        project.id,
        &NewBudget {
            alert_state: Some(json!({
                "month": window_key,
                "thresholds": [80, 100],
                "projection": false,
                "anomalies": [],
                "alertIds": [alert.to_string()],
            })),
            ..NewBudget::new("Summary", "allAccounts", 1000.0)
        },
    )
    .await?;
    sqlx::query(r#"UPDATE "Alert" SET "seriesFingerprint" = $2 WHERE "_id" = $1"#)
        .bind(alert)
        .bind(format!("cloud-budget:{budget}:{window_key}:threshold-100"))
        .execute(&deps.pool)
        .await?;
    Ok((budget, alert))
}

const MONTH_IS_OVER: &str =
    "Resolved by OneUptime: the month this cloud budget alert was raised in is over.";

#[tokio::test]
async fn an_alert_of_a_window_that_is_over_is_resolved() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Last month").await?;
    let deps = deps_for(&pool, None).await?;
    let (budget, alert) = budget_of_last_month(&deps, &project).await?;

    let result = run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(result.records_processed, 1);
    assert_eq!(
        why_resolved(&pool, &project, alert).await?.as_deref(),
        Some(MONTH_IS_OVER)
    );
    let budget_state = written(&pool, budget)
        .await?
        .alert_state
        .ok_or("the budget's state")?;
    assert_eq!(
        budget_state["month"],
        json!(Utc::now().date_naive().format("%Y-%m").to_string())
    );
    assert_eq!(budget_state["alertIds"], json!([]));
    assert!(resolve_what_is_owed(&deps).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn an_alert_of_a_window_that_is_over_is_resolved_also_when_that_fails_at_first() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Last month").await?;
    let deps = deps_for(&pool, None).await?;
    let (budget, alert) = budget_of_last_month(&deps, &project).await?;

    let outage = Outage::of_writes(&pool, &["AlertStateTimeline"]).await?;
    let result = run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(result.records_processed, 1);
    let state = written(&pool, budget).await?.alert_state;
    assert_eq!(state.ok_or("the budget's state")?["alertIds"], json!([]));
    assert_eq!(why_resolved(&pool, &project, alert).await?, None);
    // What fails is no attempt of the job's, and comes again within a minute.
    let again = resolve_what_is_owed(&deps).await?;
    let comes_again = matches!(
        &again,
        Some(Err(HandlerError::NotItsTurn { wait, .. })) if wait.as_secs() <= 60
    );
    assert!(comes_again, "{again:?}");
    outage.end(&pool).await?;

    resolve_what_is_owed(&deps)
        .await?
        .ok_or("the alert is still to be resolved")??;
    assert_eq!(
        why_resolved(&pool, &project, alert).await?.as_deref(),
        Some(MONTH_IS_OVER)
    );
    Ok(())
}

#[tokio::test]
async fn a_budget_names_the_alert_it_raised_also_when_its_check_was_not_written() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "This month").await?;
    seed_account_of_150_dollars(&pool, project.id).await?;
    let budget = NewBudget::new("Summary", "allAccounts", 100.0);
    let budget = seed_budget(&pool, project.id, &budget).await?;
    let deps = deps_for(&pool, None).await?;

    let outage = Outage::of_writes(&pool, &["CloudBudget"]).await?;
    assert!(run_job(&deps, EVALUATE_BUDGETS_JOB).await?.is_err());
    assert_eq!(written(&pool, budget).await?.alert_state, None);
    outage.end(&pool).await?;
    let alerts = alerts_of(&pool, project.id, &format!("cloud-budget:{budget}:")).await?;
    let [(alert, _)] = alerts.as_slice() else {
        return Err(format!("one alert is raised, not {alerts:?}").into());
    };

    run_job(&deps, EVALUATE_BUDGETS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    let state = written(&pool, budget).await?.alert_state;
    assert_eq!(
        state.ok_or("the budget's state")?["alertIds"],
        json!([alert.to_string()])
    );
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-budget:").await?.len(),
        1
    );
    Ok(())
}

const BUDGET_IS_CHANGED: &str = "Resolved by OneUptime: the budget was changed, or what it counts was, and this alert no longer applies to it.";

/// A budget of $180 whose account costs $150, told to a person at 80%.
async fn budget_of_a_person(deps: &ExecutorDeps, project: &Project) -> TestResult<Uuid> {
    seed_account_of_150_dollars(&deps.pool, project.id).await?;
    let budget = NewBudget {
        notify_users: vec![project.user_id],
        ..NewBudget::new("Team", "allAccounts", 180.0)
    };
    let budget = seed_budget(&deps.pool, project.id, &budget).await?;
    run_job(deps, EVALUATE_BUDGETS_JOB).await??;
    assert_eq!(notices_of(&deps.pool, budget).await?.len(), 1);
    Ok(budget)
}

/// Gives the project's user a verified email in this project so budget notices reach `TestMail`.
async fn seed_verified_email(pool: &PgPool, project: &Project) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "UserEmail" ("_id", "version", "projectId", "userId", "email", "verificationCode", "isVerified")
           VALUES ($1, 1, $2, $3, $4, '000000', TRUE)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project.id)
    .bind(project.user_id)
    .bind(format!("finance-{}@acme.test", project.user_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

/// The same server, and the emails it sends.
fn sending_email(deps: &ExecutorDeps) -> (ExecutorDeps, TestMail) {
    let mail = TestMail::default();
    let service = mail.service(Arc::clone(&deps.service));
    (deps.clone().with_mail_service(service), mail)
}

/// The email that the budget called `name` passed 80%.
fn email_of(mail: &TestMail, name: &str) -> TestResult<String> {
    let subject = format!("[Cloud Budget] Cloud budget \"{name}\" passed 80%");
    let mut emails = mail.taken().into_iter().zip(mail.bodies());
    let email = emails.find(|((_, said), _)| *said == subject);
    Ok(email.ok_or(subject)?.1)
}

/// The email about the budget called `name` says that its alert was raised, as it is on course to be
/// passed.
fn assert_tells_of_the_alert(mail: &TestMail, name: &str) -> TestResult {
    let email = email_of(mail, name)?;
    for said in [
        "An alert was raised that the budget is on course to be passed.",
        "raises another at 100%",
    ] {
        assert!(email.contains(said), "{said}: {email}");
    }
    assert!(!email.contains("No alert was raised"), "{email}");
    Ok(())
}

#[tokio::test]
async fn a_notice_says_when_its_budget_raises_an_alert() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Promises").await?;
    let (deps, mail) = sending_email(&deps_for(&pool, None).await?);
    seed_verified_email(&pool, &project).await?;
    seed_account_of_150_dollars(&pool, project.id).await?;
    for (name, thresholds) in [("Late", "80,120"), ("Early", "50,80")] {
        let budget = NewBudget {
            alert_thresholds: thresholds,
            notify_users: vec![project.user_id],
            ..NewBudget::new(name, "allAccounts", 180.0)
        };
        seed_budget(&pool, project.id, &budget).await?;
    }

    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    notices_on_their_way::finish().await;
    let late = email_of(&mail, "Late")?;
    assert!(late.contains("the budget raises one at 120%."), "{late}");
    let early = email_of(&mail, "Early")?;
    assert!(
        early.contains("No alert was raised, and none follows at 100%."),
        "{early}"
    );
    Ok(())
}

#[tokio::test]
async fn a_notice_tells_of_the_alert_that_its_budget_is_on_course_to_be_passed() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "On course").await?;
    let (deps, mail) = sending_email(&deps_for(&pool, None).await?);
    seed_verified_email(&pool, &project).await?;
    seed_account(&pool, project.id, "web", "111111111111").await?;
    for (name, amount) in [("Small", 120.0), ("Large", 180.0)] {
        let budget = NewBudget {
            alert_on_projection: true,
            notify_users: vec![project.user_id],
            ..NewBudget::new(name, "allAccounts", amount)
        };
        seed_budget(&pool, project.id, &budget).await?;
    }

    // One check finds the small one past 80% and on course, and the large one on course alone.
    set_cost_on_course(&pool, project.id, 100.0, 300.0).await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    notices_on_their_way::finish().await;
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-budget:").await?.len(),
        2
    );
    assert_eq!(mail.taken().len(), 1, "{:?}", mail.taken());
    assert_tells_of_the_alert(&mail, "Small")?;

    set_cost_on_course(&pool, project.id, 150.0, 300.0).await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    notices_on_their_way::finish().await;
    assert_tells_of_the_alert(&mail, "Large")
}

#[tokio::test]
async fn a_notice_that_a_stopped_run_left_tells_of_the_alert_that_run_raised() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Stopped").await?;
    let (deps, mail) = sending_email(&deps_for(&pool, None).await?);
    seed_verified_email(&pool, &project).await?;
    seed_account(&pool, project.id, "web", "111111111111").await?;
    set_cost_on_course(&pool, project.id, 150.0, 300.0).await?;
    let budget = NewBudget {
        alert_on_projection: true,
        notify_users: vec![project.user_id],
        ..NewBudget::new("Team", "allAccounts", 180.0)
    };
    let budget = seed_budget(&pool, project.id, &budget).await?;

    // It raises the alert, and does not come to write that down.
    let outage = Outage::of_writes(&pool, &["CloudBudget"]).await?;
    assert!(run_job(&deps, EVALUATE_BUDGETS_JOB).await?.is_err());
    outage.end(&pool).await?;
    assert_eq!(written(&pool, budget).await?.alert_state, None);
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-budget:").await?.len(),
        1
    );
    assert!(mail.taken().is_empty());

    sqlx::query(
        r#"UPDATE "OwnerNotificationDelivery"
           SET "attemptedAt" = "attemptedAt" - INTERVAL '10 minutes'"#,
    )
    .execute(&pool)
    .await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    notices_on_their_way::finish().await;
    assert_tells_of_the_alert(&mail, "Team")?;
    assert_eq!(notices_of(&pool, budget).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_budget_that_is_raised_tells_again_as_its_new_amount_is_passed() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Raised").await?;
    let deps = deps_for(&pool, None).await?;
    let budget = budget_of_a_person(&deps, &project).await?;
    let first_notice = notices_of(&pool, budget).await?;
    set_cost(&pool, project.id, 200.0).await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    let of_budget = format!("cloud-budget:{budget}:");
    let first_alert = open_alerts_of(&pool, &project, &of_budget).await?;
    assert_eq!(first_alert.len(), 1, "{first_alert:?}");

    // What does not change what a share is of tells nothing twice.
    for set in [
        r#""name" = 'The team'"#,
        r#""alertSeverityId" = (SELECT "_id" FROM "AlertSeverity" LIMIT 1)"#,
        r#""alertThresholds" = '50,80,90,100'"#,
        r#""alertThresholds" = '100'"#,
        r#""alertThresholds" = '80,100'"#,
    ] {
        save_budget(&deps, budget, set).await?;
        assert_eq!(notices_of(&pool, budget).await?, first_notice, "{set}");
        assert_eq!(
            alerts_of(&pool, project.id, &of_budget).await?,
            first_alert,
            "{set}"
        );
        assert_eq!(why_resolved(&pool, &project, first_alert[0].0).await?, None);
    }

    save_budget(&deps, budget, r#""monthlyAmount" = 1000"#).await?;
    assert_eq!(
        why_resolved(&pool, &project, first_alert[0].0)
            .await?
            .as_deref(),
        Some(BUDGET_IS_CHANGED)
    );
    let state = written(&pool, budget).await?.alert_state;
    let state = state.ok_or("the budget's state")?;
    assert_eq!(state["thresholds"], json!([]));
    assert_eq!(state["alertIds"], json!([]));

    // At 85% the person is told again, and once: a correction is no reason to tell twice.
    let mut told_again = Vec::new();
    for dollars in [850.0, 790.0, 850.0] {
        set_cost(&pool, project.id, dollars).await?;
        run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
        told_again.push(notices_of(&pool, budget).await?);
    }
    assert_eq!(told_again[0].len(), 1);
    assert_ne!(told_again[0], first_notice);
    assert!(told_again.iter().all(|told| *told == told_again[0]));
    assert!(open_alerts_of(&pool, &project, &of_budget)
        .await?
        .is_empty());

    set_cost(&pool, project.id, 1_100.0).await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    let new_alert = open_alerts_of(&pool, &project, &of_budget).await?;
    assert_eq!(new_alert.len(), 1, "{new_alert:?}");
    // It is known by the same name, and is another one.
    assert_eq!(new_alert[0].1, first_alert[0].1);
    assert_ne!(new_alert[0].0, first_alert[0].0);
    Ok(())
}

/// The thresholds that `budget` told, and its alerts.
async fn told_by(pool: &PgPool, budget: Uuid) -> TestResult<(Value, Value)> {
    let state = written(pool, budget).await?.alert_state;
    let state = state.ok_or("the budget's state")?;
    Ok((state["thresholds"].clone(), state["alertIds"].clone()))
}

#[tokio::test]
async fn a_budget_raises_its_alert_once_the_server_opens_alerts_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "No alerts for now").await?;
    let deps = deps_for(&pool, None).await?;
    let no_alerts = opening_no_alert(&deps);
    // Its person is told by a notice all the same.
    let budget = budget_of_a_person(&no_alerts, &project).await?;
    let notice = notices_of(&pool, budget).await?;
    let of_budget = format!("cloud-budget:{budget}:");
    set_cost(&pool, project.id, 200.0).await?;
    for _ in 0..2 {
        run_job(&no_alerts, EVALUATE_BUDGETS_JOB).await??;
        assert!(alerts_of(&pool, project.id, &of_budget).await?.is_empty());
        assert_eq!(told_by(&pool, budget).await?, (json!([80]), json!([])));
    }

    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    let alerts = open_alerts_of(&pool, &project, &of_budget).await?;
    let [(alert, _)] = alerts.as_slice() else {
        return Err(format!("one alert is raised, not {alerts:?}").into());
    };
    let told = (json!([80, 100]), json!([alert.to_string()]));
    assert_eq!(told_by(&pool, budget).await?, told);
    assert_eq!(notices_of(&pool, budget).await?, notice);

    // An alert that is open is resolved whether or not the server opens others.
    save_budget(&no_alerts, budget, r#""monthlyAmount" = 1000"#).await?;
    assert_eq!(
        why_resolved(&pool, &project, *alert).await?.as_deref(),
        Some(BUDGET_IS_CHANGED)
    );
    Ok(())
}

#[tokio::test]
async fn a_budget_that_is_turned_on_again_tells_its_people_anew() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Turned on again").await?;
    let deps = deps_for(&pool, None).await?;
    let budget = budget_of_a_person(&deps, &project).await?;
    let first_notice = notices_of(&pool, budget).await?;

    save_budget(&deps, budget, r#""isEnabled" = FALSE"#).await?;
    assert_eq!(written(&pool, budget).await?.alert_state, None);
    assert!(notices_of(&pool, budget).await?.is_empty());
    let mut told_again = Vec::new();
    for _ in 0..2 {
        save_budget(&deps, budget, r#""isEnabled" = TRUE"#).await?;
        told_again.push(notices_of(&pool, budget).await?);
    }
    assert_eq!(told_again[0].len(), 1);
    assert_ne!(told_again[0], first_notice);
    assert_eq!(told_again[1], told_again[0]);
    Ok(())
}

/// A year split by month is checked over this month, as a month's budget is: what the one told, the
/// other has not.
#[tokio::test]
async fn a_budget_of_another_period_tells_anew_before_its_old_one_is_over() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Another period").await?;
    let deps = deps_for(&pool, None).await?;
    let month = Utc::now().format("%Y-%m").to_string();
    let share_of_a_year = format!("{month}/1");
    let (budget, alert) = budget_that_told(&deps, &project, &share_of_a_year).await?;
    let people = [project.user_id];
    let (id, key) = (project.id, share_of_a_year.as_str());
    let old_notice = plan(&pool, id, budget, key, 80.0, &people, Utc::now()).await;
    assert_eq!(old_notice.to_tell.len(), 1);
    sqlx::query(
        r#"INSERT INTO "CloudBudgetNotifyUser" ("cloudBudgetId", "userId") VALUES ($1, $2)"#,
    )
    .bind(budget)
    .bind(project.user_id)
    .execute(&pool)
    .await?;
    seed_account(&pool, project.id, "web", "111111111111").await?;
    set_cost(&pool, project.id, 850.0).await?;

    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    assert_eq!(
        why_resolved(&pool, &project, alert).await?.as_deref(),
        Some(BUDGET_IS_CHANGED)
    );
    let state = written(&pool, budget).await?.alert_state;
    let state = state.ok_or("the budget's state")?;
    assert_eq!(state["month"], json!(month));
    assert_eq!(state["thresholds"], json!([80]));
    let told = notices_of(&pool, budget).await?;
    let old_ids: Vec<Uuid> = old_notice
        .to_tell
        .iter()
        .filter_map(|told| told.0)
        .collect();
    assert_eq!(told.len(), 1);
    assert_ne!(told, old_ids);
    Ok(())
}

/// Every budget that is not of accounts for a month reads its own costs: whatever it is changed in,
/// it goes by what it is from there on.
#[tokio::test]
async fn a_budget_of_its_own_costs_tells_again_once_it_is_changed() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool, "Changed").await?;
    let web = seed_account(&pool, project.id, "web", "111111111111").await?;
    let today = Utc::now().date_naive();
    let ec2 =
        |billed: f64, net: f64| cost_row(project.id, web, today, "Amazon EC2", billed, billed, net);
    insert_costs(&clickhouse, &[ec2(1_050.0, 700.0)]).await?;
    let billed = |name, scope, amount| NewBudget {
        cost_basis: Some("billed"),
        ..NewBudget::new(name, scope, amount)
    };
    let service_is = |service: &str| {
        json!([{ "conditions": [
            { "field": "service", "operator": "is", "values": [service] }
        ]}])
    };
    let of_s3 = format!(r#""filterRules" = '{}'"#, service_is("Amazon S3"));
    let of_ec2 = format!(r#""filterRules" = '{}'"#, service_is("Amazon EC2"));
    let changes = [
        (
            NewBudget {
                period: "quarter",
                ..billed("Quarter", "allAccounts", 1000.0)
            },
            r#""monthlyAmount" = 2000"#,
            r#""monthlyAmount" = 1040"#,
        ),
        (
            NewBudget {
                period: "year",
                ..billed("Year", "allAccounts", 1000.0)
            },
            r#""monthlyAmount" = 2000"#,
            r#""monthlyAmount" = 1040"#,
        ),
        (
            NewBudget {
                period: "year",
                plan_split: "equal",
                ..billed("Year by month", "allAccounts", 12_000.0)
            },
            r#""monthlyAmount" = 24000"#,
            r#""monthlyAmount" = 12480"#,
        ),
        (
            NewBudget {
                period: "quarter",
                ..billed("Another basis", "allAccounts", 1000.0)
            },
            r#""costBasis" = 'net'"#,
            r#""costBasis" = 'billed'"#,
        ),
        (
            NewBudget {
                filter_rules: Some(service_is("Amazon EC2")),
                ..billed("Other costs", "filter", 1000.0)
            },
            of_s3.as_str(),
            of_ec2.as_str(),
        ),
    ];
    let deps = deps_for(&pool, Some(clickhouse.clone())).await?;
    for (budget, changed, passed_again) in &changes {
        let name = budget.name;
        let budget = seed_budget(&pool, project.id, budget).await?;
        let of_budget = format!("cloud-budget:{budget}:");
        save_budget(&deps, budget, r#""version" = 2"#).await?;
        let first = open_alerts_of(&pool, &project, &of_budget).await?;
        assert_eq!(first.len(), 1, "{name}: {first:?}");

        save_budget(&deps, budget, changed).await?;
        assert_eq!(
            why_resolved(&pool, &project, first[0].0).await?.as_deref(),
            Some(BUDGET_IS_CHANGED),
            "{name}"
        );
        save_budget(&deps, budget, passed_again).await?;
        let again = open_alerts_of(&pool, &project, &of_budget).await?;
        assert_eq!(again.len(), 1, "{name}: {again:?}");
        assert_eq!(again[0].1, first[0].1, "{name}");
    }
    Ok(())
}

/// No check comes to a budget that is deleted or turned off, nor to one whose cost group is
/// deleted, so what it raised is over: the run that follows its write resolves it, and the hourly
/// one what that left open.
#[tokio::test]
async fn the_alerts_of_a_budget_that_is_deleted_or_turned_off_are_resolved() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "This month").await?;
    seed_account_of_150_dollars(&pool, project.id).await?;
    let deps = deps_for(&pool, None).await?;
    let mut raised = Vec::new();
    for name in ["Kept", "Deleted", "Off", "Of a cost group"] {
        let budget = NewBudget::new(name, "allAccounts", 100.0);
        raised.push(seed_budget(&pool, project.id, &budget).await?);
    }
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    let mut open = Vec::new();
    for budget in &raised {
        let alerts = alerts_of(&pool, project.id, &format!("cloud-budget:{budget}:")).await?;
        let [(alert, _)] = alerts.as_slice() else {
            return Err(format!("one alert is raised, not {alerts:?}").into());
        };
        open.push((*budget, *alert));
    }
    let [kept, deleted, off, of_group] = open[..] else {
        return Err("four budgets".into());
    };

    for (sql, budget) in [
        (r#"DELETE FROM "CloudBudget" WHERE "_id" = $1"#, deleted.0),
        (
            r#"UPDATE "CloudBudget" SET "isEnabled" = FALSE WHERE "_id" = $1"#,
            off.0,
        ),
        // As the delete of its cost group leaves it.
        (
            r#"UPDATE "CloudBudget" SET "scope" = 'costGroup' WHERE "_id" = $1"#,
            of_group.0,
        ),
    ] {
        sqlx::query(sql).bind(budget).execute(&pool).await?;
    }
    let outage = Outage::of_writes(&pool, &["AlertStateTimeline"]).await?;
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    for (_, alert) in &open {
        assert_eq!(why_resolved(&pool, &project, *alert).await?, None);
    }
    outage.end(&pool).await?;

    // The run of one budget resolves its own alerts alone.
    let of = |(budget, _): (Uuid, Uuid)| json!({ "data": { "cloudBudgetId": budget.to_string() } });
    let why = |(_, alert): (Uuid, Uuid)| why_resolved(&pool, &project, alert);
    run_job_with(&deps, EVALUATE_BUDGETS_JOB, of(deleted)).await??;
    let words = "Resolved by OneUptime: the budget that raised this alert was deleted.";
    assert_eq!(why(deleted).await?.as_deref(), Some(words));
    assert_eq!(why(off).await?, None);
    run_job_with(&deps, EVALUATE_BUDGETS_JOB, of(off)).await??;
    let words = "Resolved by OneUptime: the budget that raised this alert was turned off.";
    assert_eq!(why(off).await?.as_deref(), Some(words));
    // It is compared with what its scope costs all the same, and has told nobody of it.
    let figures = written(&pool, off.0).await?;
    assert!(close(figures.spent_this_month, 150.0), "{figures:?}");
    assert_eq!(figures.alert_state, None);

    // The hourly run resolves the rest, and leaves the alert of the budget that is checked.
    run_job(&deps, EVALUATE_BUDGETS_JOB).await??;
    let words =
        "Resolved by OneUptime: the cost group that this alert's budget counted was deleted.";
    assert_eq!(why(of_group).await?.as_deref(), Some(words));
    assert_eq!(why(kept).await?, None);

    // Turned on again, it says anew what is so.
    sqlx::query(r#"UPDATE "CloudBudget" SET "isEnabled" = TRUE WHERE "_id" = $1"#)
        .bind(off.0)
        .execute(&pool)
        .await?;
    run_job_with(&deps, EVALUATE_BUDGETS_JOB, of(off)).await??;
    let alerts = alerts_of(&pool, project.id, &format!("cloud-budget:{}:", off.0)).await?;
    let mut new = alerts.iter().filter(|(alert, _)| *alert != off.1);
    let (Some((new, _)), None) = (new.next(), new.next()) else {
        return Err(format!("one new alert is raised, not {alerts:?}").into());
    };
    assert_eq!(why((off.0, *new)).await?, None);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn seed_commitment(
    pool: &PgPool,
    project_id: Uuid,
    account: Uuid,
    name: &str,
    kind: &str,
    state: &str,
    ends_in_days: i64,
    is_auto_renew: bool,
    week_utilization: f64,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let now = Utc::now();
    sqlx::query(
        r#"INSERT INTO "CloudCommitment" ("_id", "version", "projectId", "cloudAccountId", "provider",
               "commitmentId", "kind", "name", "commitmentType", "state", "startsAt", "endsAt",
               "isAutoRenew", "currency", "utilizationPercent", "weekUtilizationPercent", "figures")
           VALUES ($1, 1, $2, $3, 'aws', $4, $5, $6, 'm5.large', $7, $8, $9, $10, 'USD',
                   $11::float8::numeric, $11::float8::numeric, $12)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(account)
    .bind(format!("ri-{}", id.simple()))
    .bind(kind)
    .bind(name)
    .bind(state)
    .bind(now - Duration::days(300))
    .bind(now + Duration::days(ends_in_days) + Duration::hours(1))
    .bind(is_auto_renew)
    .bind(week_utilization)
    .bind(json!({"days": 30, "commitmentCost": 200, "coveredOnDemandCost": 300, "weekUnusedCost": 14}))
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn a_commitment_alerts_as_its_end_nears_and_at_low_use_and_low_coverage() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let account = seed_account(&pool, project.id, "web", "111111111111").await?;
    let ending = seed_commitment(
        &pool,
        project.id,
        account,
        "web-ri",
        "reservations",
        "active",
        20,
        false,
        40.0,
    )
    .await?;
    let renewing = seed_commitment(
        &pool,
        project.id,
        account,
        "web-sp",
        "savings-plans",
        "active",
        20,
        true,
        95.0,
    )
    .await?;
    let ended = seed_commitment(
        &pool,
        project.id,
        account,
        "old-ri",
        "reservations",
        "expired",
        -2,
        false,
        10.0,
    )
    .await?;
    set_coverage(&pool, account, 75.0).await?;
    let deps = deps_for(&pool, None).await?;

    run_job(&deps, EVALUATE_COMMITMENTS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    // The project's settings are made with their defaults, and the coverage remembered.
    let setting = sqlx::query(
        r#"SELECT "commitmentCoverageThreshold", "commitmentAlertState" FROM "CloudCostSetting" WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        setting.try_get::<Option<i32>, _>("commitmentCoverageThreshold")?,
        Some(60)
    );
    let coverage_key = format!("{account}|savings-plans");
    assert_eq!(
        setting.try_get::<Option<Value>, _>("commitmentAlertState")?,
        Some(json!({"coverage": {coverage_key.clone(): {"percent": 75}}}))
    );
    let ending_alerts =
        alerts_of(&pool, project.id, &format!("cloud-commitment:{ending}:")).await?;
    assert_eq!(
        ending_alerts
            .iter()
            .map(|(_, f)| f.clone())
            .collect::<Vec<_>>(),
        vec![
            format!("cloud-commitment:{ending}:expiry-30"),
            format!("cloud-commitment:{ending}:under-use"),
        ]
    );
    let expiry_alert = ending_alerts.first().map(|(id, _)| *id).ok_or("expiry")?;
    let under_use_alert = ending_alerts.get(1).map(|(id, _)| *id).ok_or("under use")?;
    let title: String = sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "_id" = $1"#)
        .bind(expiry_alert)
        .fetch_one(&pool)
        .await?;
    assert_eq!(title, "Reserved Instance web-ri ends in 20 days");
    let state: Option<Value> =
        sqlx::query_scalar(r#"SELECT "alertState" FROM "CloudCommitment" WHERE "_id" = $1"#)
            .bind(ending)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        state,
        Some(json!({
            "expiryThresholds": [90, 30],
            "expiryAlertId": expiry_alert.to_string(),
            "underUseAlertId": under_use_alert.to_string(),
        }))
    );
    for quiet in [renewing, ended] {
        assert!(
            alerts_of(&pool, project.id, &format!("cloud-commitment:{quiet}:"))
                .await?
                .is_empty()
        );
    }

    // Again: nothing is raised twice. Then its use recovers and the coverage drops.
    run_job(&deps, EVALUATE_COMMITMENTS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-commitment")
            .await?
            .len(),
        2
    );
    sqlx::query(r#"UPDATE "CloudCommitment" SET "weekUtilizationPercent" = 92 WHERE "_id" = $1"#)
        .bind(ending)
        .execute(&pool)
        .await?;
    set_coverage(&pool, account, 40.0).await?;
    run_job(&deps, EVALUATE_COMMITMENTS_JOB)
        .await?
        .map_err(|err| format!("{err:?}"))?;

    let under_use_state: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(under_use_alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(under_use_state, Some(project.resolved_state));
    let root_cause: Option<String> = sqlx::query_scalar(
        r#"SELECT "rootCause" FROM "AlertStateTimeline" WHERE "alertId" = $1 AND "alertStateId" = $2"#,
    )
    .bind(under_use_alert)
    .bind(project.resolved_state)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        root_cause.as_deref(),
        Some("Resolved by OneUptime: it is back at or above the threshold.")
    );
    let state: Option<Value> =
        sqlx::query_scalar(r#"SELECT "alertState" FROM "CloudCommitment" WHERE "_id" = $1"#)
            .bind(ending)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        state,
        Some(json!({"expiryThresholds": [90, 30], "expiryAlertId": expiry_alert.to_string()}))
    );
    let coverage_alerts = alerts_of(
        &pool,
        project.id,
        &format!("cloud-commitment-coverage:{coverage_key}"),
    )
    .await?;
    assert_eq!(coverage_alerts.len(), 1);
    let coverage_alert = coverage_alerts
        .first()
        .map(|(id, _)| *id)
        .ok_or("coverage")?;
    let coverage_title: String =
        sqlx::query_scalar(r#"SELECT "title" FROM "Alert" WHERE "_id" = $1"#)
            .bind(coverage_alert)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        coverage_title,
        "Savings Plans cover 40% of the web account (AWS 111111111111)'s eligible spend"
    );
    let setting_state: Option<Value> = sqlx::query_scalar(
        r#"SELECT "commitmentAlertState" FROM "CloudCostSetting" WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        setting_state,
        Some(
            json!({"coverage": {coverage_key: {"percent": 40, "alertId": coverage_alert.to_string()}}})
        )
    );
    Ok(())
}

/// A commitment that is used at 40%, and the alert that its check raised of it.
async fn little_used_commitment(
    deps: &ExecutorDeps,
    project: &Project,
    account: Uuid,
) -> TestResult<(Uuid, Uuid)> {
    let commitment = seed_commitment(
        &deps.pool,
        project.id,
        account,
        "web-ri",
        "reservations",
        "active",
        200,
        false,
        40.0,
    )
    .await?;
    check_commitments(deps).await?;
    let alerts = alerts_of(&deps.pool, project.id, "cloud-commitment:").await?;
    let [(alert, _)] = alerts.as_slice() else {
        return Err(format!("one alert is raised, not {alerts:?}").into());
    };
    Ok((commitment, *alert))
}

async fn check_commitments(deps: &ExecutorDeps) -> TestResult {
    let ran = run_job(deps, EVALUATE_COMMITMENTS_JOB).await?;
    ran.map_err(|err| format!("{err:?}"))?;
    Ok(())
}

/// Savings plans cover `percent` of the account's spend from now on.
async fn set_coverage(pool: &PgPool, account: Uuid, percent: f64) -> TestResult {
    let summary = json!({ "state": "reading", "commitments": {
        "state": "reading", "currency": "USD", "kinds": [
            {"kind": "savings-plans", "coveredSpend": percent, "onDemandSpend": 100.0 - percent}
        ],
    }});
    sqlx::query(r#"UPDATE "CloudAccount" SET "savingsSummary" = $2 WHERE "_id" = $1"#)
        .bind(account)
        .bind(summary)
        .execute(pool)
        .await?;
    Ok(())
}

/// The names of `alerts`, in order.
fn names(alerts: &[(Uuid, String)]) -> Vec<String> {
    let mut names: Vec<String> = alerts.iter().map(|(_, name)| name.clone()).collect();
    names.sort();
    names
}

/// The alert of a farther day stays open until the one that takes its place is raised.
#[tokio::test]
async fn a_commitment_raises_its_alerts_once_the_server_opens_alerts_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let account = seed_account(&pool, project.id, "web", "111111111111").await?;
    let deps = deps_for(&pool, None).await?;
    let no_alerts = opening_no_alert(&deps);
    let commitment = seed_commitment(
        &pool,
        project.id,
        account,
        "web-ri",
        "reservations",
        "active",
        60,
        false,
        95.0,
    )
    .await?;
    let named = |what: &str| format!("cloud-commitment:{commitment}:{what}");
    let open = || open_alerts_of(&pool, &project, "cloud-commitment");
    set_coverage(&pool, account, 75.0).await?;
    check_commitments(&no_alerts).await?;
    assert!(open().await?.is_empty());
    check_commitments(&deps).await?;
    let of_90_days = open().await?;
    assert_eq!(names(&of_90_days), [named("expiry-90")]);

    // 20 days before its end it is little used, and the plans cover less.
    sqlx::query(
        r#"UPDATE "CloudCommitment" SET "endsAt" = $2, "weekUtilizationPercent" = 40
           WHERE "_id" = $1"#,
    )
    .bind(commitment)
    .bind(Utc::now() + Duration::days(20) + Duration::hours(1))
    .execute(&pool)
    .await?;
    set_coverage(&pool, account, 40.0).await?;
    for _ in 0..2 {
        check_commitments(&no_alerts).await?;
        assert_eq!(open().await?, of_90_days);
    }

    check_commitments(&deps).await?;
    let coverage = format!("cloud-commitment-coverage:{account}|savings-plans");
    let expected = [coverage, named("expiry-30"), named("under-use")];
    let raised = open().await?;
    assert_eq!(names(&raised), expected);
    check_commitments(&deps).await?;
    assert_eq!(open().await?, raised);
    Ok(())
}

#[tokio::test]
async fn a_commitment_that_is_gone_has_its_alert_resolved_also_when_that_fails_at_first(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let account = seed_account(&pool, project.id, "web", "111111111111").await?;
    let deps = deps_for(&pool, None).await?;
    let (_, alert) = little_used_commitment(&deps, &project, account).await?;

    let lists_nothing = CommitmentInventoryRead {
        records: Vec::new(),
        complete: true,
        state: CostState::Reading,
        message: None,
    };
    let outage = Outage::of_writes(&pool, &["AlertStateTimeline"]).await?;
    let kept = write_commitments(
        &deps,
        project.id,
        "aws",
        &lists_nothing,
        &HashMap::from([("111111111111".to_string(), account)]),
        &HashSet::from(["111111111111".to_string()]),
        None,
        Utc::now(),
    )
    .await?;
    assert_eq!(kept.removed, 1);
    assert_eq!(why_resolved(&pool, &project, alert).await?, None);
    outage.end(&pool).await?;

    resolve_what_is_owed(&deps)
        .await?
        .ok_or("the alert is still to be resolved")??;
    assert_eq!(
        why_resolved(&pool, &project, alert).await?.as_deref(),
        Some("Resolved by OneUptime: the cloud no longer lists the commitment.")
    );
    Ok(())
}

#[tokio::test]
async fn an_alert_that_was_still_to_be_resolved_stays_open_when_its_reason_is_back() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let account = seed_account(&pool, project.id, "web", "111111111111").await?;
    let deps = deps_for(&pool, None).await?;
    let (commitment, alert) = little_used_commitment(&deps, &project, account).await?;
    let is_used_at = |percent: f64| {
        sqlx::query(
            r#"UPDATE "CloudCommitment" SET "weekUtilizationPercent" = $2::float8::numeric
               WHERE "_id" = $1"#,
        )
        .bind(commitment)
        .bind(percent)
        .execute(&pool)
    };

    let outage = Outage::of_writes(&pool, &["AlertStateTimeline"]).await?;
    is_used_at(92.0).await?;
    check_commitments(&deps).await?;
    outage.end(&pool).await?;
    is_used_at(40.0).await?;
    check_commitments(&deps).await?;

    assert!(resolve_what_is_owed(&deps).await?.is_none());
    assert_eq!(why_resolved(&pool, &project, alert).await?, None);
    let state: Value =
        sqlx::query_scalar(r#"SELECT "alertState" FROM "CloudCommitment" WHERE "_id" = $1"#)
            .bind(commitment)
            .fetch_one(&pool)
            .await?;
    assert_eq!(state["underUseAlertId"], json!(alert.to_string()));
    assert_eq!(
        alerts_of(&pool, project.id, "cloud-commitment:")
            .await?
            .len(),
        1
    );
    Ok(())
}

/// A savings plan of `account` that ends in 25 days, once the account's coverage has fallen to 40%
/// too: each has its alert.
async fn ending_commitment_and_low_coverage(
    deps: &ExecutorDeps,
    project: &Project,
    account: Uuid,
) -> TestResult<Uuid> {
    let commitment = seed_commitment(
        &deps.pool,
        project.id,
        account,
        "web-sp",
        "savings-plans",
        "active",
        25,
        false,
        95.0,
    )
    .await?;
    for percent in [75.0, 40.0] {
        set_coverage(&deps.pool, account, percent).await?;
        check_commitments(deps).await?;
    }
    Ok(commitment)
}

/// The next check resolves the alerts of an account's commitments and of its coverage once the
/// account is deleted, and leaves those of another account open (#20681).
#[tokio::test]
async fn the_alerts_of_a_cloud_account_that_is_deleted_are_resolved() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let deps = deps_for(&pool, None).await?;
    let mut accounts = Vec::new();
    for number in ["111111111111", "222222222222"] {
        let account = seed_account(&pool, project.id, "web", number).await?;
        let commitment = ending_commitment_and_low_coverage(&deps, &project, account).await?;
        accounts.push((account, commitment));
    }
    let open = || open_alerts_of(&pool, &project, "cloud-commitment");
    assert_eq!(open().await?.len(), 4);

    for ((account, commitment), still_open) in accounts.into_iter().zip([2, 0]) {
        sqlx::query(r#"DELETE FROM "CloudAccount" WHERE "_id" = $1"#)
            .bind(account)
            .execute(&pool)
            .await?;
        check_commitments(&deps).await?;
        for (name, why) in [
            (
                format!("cloud-commitment:{commitment}:expiry-30"),
                "Resolved by OneUptime: the commitment is gone. Its cloud account was deleted, or its cloud no longer lists it.",
            ),
            (
                format!("cloud-commitment-coverage:{account}|savings-plans"),
                "Resolved by OneUptime: the cloud account that this alert is about was deleted.",
            ),
        ] {
            for (alert, _) in alerts_of(&pool, project.id, &name).await? {
                assert_eq!(why_resolved(&pool, &project, alert).await?.as_deref(), Some(why));
            }
        }
        assert_eq!(open().await?.len(), still_open);
    }
    let remembered: Value = sqlx::query_scalar(
        r#"SELECT "commitmentAlertState" FROM "CloudCostSetting" WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(remembered, json!({"coverage": {}}));
    Ok(())
}

/// Turns the project's commitment alerts on or off, and checks its commitments.
async fn switch_commitment_alerts(
    deps: &ExecutorDeps,
    project: &Project,
    is_on: bool,
) -> TestResult {
    sqlx::query(
        r#"UPDATE "CloudCostSetting" SET "isCommitmentAlertsEnabled" = $2 WHERE "projectId" = $1"#,
    )
    .bind(project.id)
    .bind(is_on)
    .execute(&deps.pool)
    .await?;
    check_commitments(deps).await
}

/// A person resolves `alert`.
async fn resolve_by_hand(deps: &ExecutorDeps, project: &Project, alert: Uuid) -> TestResult {
    let data = json!({
        "projectId": project.id.to_string(),
        "alertId": alert.to_string(),
        "alertStateId": project.resolved_state.to_string(),
        "rootCause": "Renewed by hand",
    });
    let data = data.as_object().cloned().ok_or("an object")?;
    let table = find_table("AlertStateTimeline").ok_or("AlertStateTimeline")?;
    deps.service
        .create_with(table, CreateBy::new(data, InteractionProps::root()))
        .await?;
    Ok(())
}

/// What an alert said is told again once OneUptime resolved it for another reason than that it is
/// not so any more: the alerts were off, or a renewal was taken back.
#[tokio::test]
async fn a_commitment_and_a_low_coverage_are_told_again_once_the_alerts_are_on_again() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Commitments").await?;
    let account = seed_account(&pool, project.id, "web", "111111111111").await?;
    let deps = deps_for(&pool, None).await?;
    let commitment = ending_commitment_and_low_coverage(&deps, &project, account).await?;
    let expected = vec![
        format!("cloud-commitment-coverage:{account}|savings-plans"),
        format!("cloud-commitment:{commitment}:expiry-30"),
    ];
    let open = || open_alerts_of(&pool, &project, "cloud-commitment");
    let first = open().await?;
    assert_eq!(names(&first), expected);

    switch_commitment_alerts(&deps, &project, false).await?;
    for (alert, name) in &first {
        assert_eq!(
            why_resolved(&pool, &project, *alert).await?.as_deref(),
            Some("Resolved by OneUptime: commitment alerts were turned off."),
            "{name}"
        );
    }
    switch_commitment_alerts(&deps, &project, true).await?;
    let again = open().await?;
    assert_eq!(names(&again), expected);
    // Switched on once more, it says nothing twice, and what a person resolved stays resolved.
    for (alert, _) in &again {
        resolve_by_hand(&deps, &project, *alert).await?;
    }
    switch_commitment_alerts(&deps, &project, true).await?;
    assert!(open().await?.is_empty());

    for (renews, open_now) in [(true, 0), (false, 1)] {
        sqlx::query(r#"UPDATE "CloudCommitment" SET "isAutoRenew" = $2 WHERE "_id" = $1"#)
            .bind(commitment)
            .bind(renews)
            .execute(&pool)
            .await?;
        check_commitments(&deps).await?;
        let of_commitment = format!("cloud-commitment:{commitment}:expiry-30");
        let open = open_alerts_of(&pool, &project, &of_commitment).await?;
        assert_eq!(open.len(), open_now, "{open:?}");
    }
    Ok(())
}
