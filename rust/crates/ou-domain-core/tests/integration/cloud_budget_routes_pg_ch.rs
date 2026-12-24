//! Live PostgreSQL + ClickHouse tests of `CloudBudgetAPI`'s routes (#14468), as the Dashboard's
//! budget page and Forecast page call them:
//! - `POST /cloud-budget/:budgetId/spend` answers a budget's period month by month, this month's
//!   days, the full months before it, its forecast and what cost the most, read from the costs
//!   kept in `CloudCostV1` on the budget's basis - and never another project's;
//! - `POST /cloud-budget/forecast` answers a scope's forecast and a what-if;
//! - a cost group's are what the group is charged, as its page says it (#14581);
//! - a person who may not read costs is refused;
//! - a scheduled cost report says of a budget what its page says on the report's last day, and
//!   names the budgets for what it is of (#18756).

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{Datelike, Duration, NaiveDate, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_ch::{testing::fresh_clickhouse, ClickHouseClient};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::testing::{fresh_pool, store_record};
use ou_db_pg::{
    InteractionProps, PermissionScope, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_budgets::routes::{routes, BudgetRoutesState};
use ou_domain_core::cloud_cost_reports::content::{
    build, BudgetLine, BuildRequest, Sources, StoredReport,
};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SIGNING: &str = "cloud-budget-routes-signing-key";

fn grant(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None::<PermissionScope>,
        team_id: None,
        team_name: None,
    }
}

fn bearer(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    user: Uuid,
    permission: &str,
) -> Result<String, AnyError> {
    resolver.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![grant(permission)],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

async fn post(
    router: &Router,
    uri: &str,
    authorization: &str,
    project: Uuid,
    body: Value,
) -> Result<(StatusCode, Value), AnyError> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("authorization", authorization)
        .header("tenantid", project.to_string())
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let body = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

/// A cost kept of one service on one day, on each basis.
fn cost_row(project_id: Uuid, account: Uuid, day: NaiveDate, service: &str, billed: f64) -> Value {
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
        "resourceId": "",
        "cost": billed,
        "amortizedCost": billed * 0.9,
        "netCost": billed * 0.8,
        "currency": "USD",
        "costInUsd": billed,
        "amortizedCostInUsd": billed * 0.9,
        "netCostInUsd": billed * 0.8,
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

fn first_of_month(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// The first of the month `count` months before `day`'s.
fn months_back(day: NaiveDate, count: u32) -> NaiveDate {
    let mut month = first_of_month(day);
    for _ in 0..count {
        month = first_of_month(month - Duration::days(1));
    }
    month
}

async fn seed_project(pool: &PgPool, name: &str) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_budget(
    pool: &PgPool,
    project_id: Uuid,
    scope: &str,
    cost_group: Option<Uuid>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudBudget" ("_id", "version", "projectId", "name", "isEnabled", "scope",
               "cloudCostGroupId", "monthlyAmount", "currency", "costBasis", "period",
               "fiscalYearStartMonth", "alertThresholds", "alertOnProjection", "alertOnAnomaly")
           VALUES ($1, 1, $2, 'Every account', TRUE, $3, $4, 1000::numeric, 'USD', 'billed',
                   'month', 1, '80,100', FALSE, FALSE)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(scope)
    .bind(cost_group)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A cost view of the project's whose one group takes EC2, and the group's id.
async fn seed_cost_group(pool: &PgPool, project_id: Uuid) -> Result<Uuid, AnyError> {
    let view = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "CloudCostView" ("_id", "version", "projectId", "name") VALUES ($1, 1, $2, 'Teams')"#)
        .bind(view)
        .bind(project_id)
        .execute(pool)
        .await?;
    let group = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudCostGroup" ("_id", "version", "projectId", "cloudCostViewId", "name", "order", "rules")
           VALUES ($1, 1, $2, $3, 'Payments', 1, $4)"#,
    )
    .bind(group)
    .bind(project_id)
    .bind(view)
    .bind(json!([{"conditions": [
        {"field": "service", "operator": "contains", "values": ["ec2"]}
    ]}]))
    .execute(pool)
    .await?;
    Ok(group)
}

/// The routes over `pool` and `clickhouse`, and who may ask them in `project`.
fn budget_routes(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project: Uuid,
) -> (Arc<InMemoryAuthResolver>, Router) {
    let resolver = Arc::new(InMemoryAuthResolver::new(SIGNING));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let router = routes(Arc::new(BudgetRoutesState {
        auth: resolver.clone(),
        pool: pool.clone(),
        clickhouse: Some(clickhouse.clone()),
        products: Arc::new(ServerProducts::new(service, "", false)),
    }));
    (resolver, router)
}

fn close(value: &Value, expected: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|value| (value - expected).abs() < 1e-6)
}

/// A budget's page: its month, its days through today, the full months before it (a trend of
/// four months), its forecast and the services that cost the most - read on the budget's basis
/// from the costs kept, and never another project's. A scope's forecast says the months ahead,
/// and a what-if scales those from the month it names.
#[tokio::test]
async fn a_budgets_page_and_a_forecast_read_the_costs_kept() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool, "Acme").await?;
    let other = seed_project(&pool, "Elsewhere").await?;
    let account = Uuid::new_v4();
    let today = Utc::now().date_naive();
    let this_month = first_of_month(today);
    // Four full months of 300, 310, 320 and 330 a month, and 10 a day this month so far.
    let mut rows = Vec::new();
    for (back, amount) in [(4u32, 300.0), (3, 310.0), (2, 320.0), (1, 330.0)] {
        rows.push(cost_row(
            project,
            account,
            months_back(today, back),
            "Amazon EC2",
            amount,
        ));
    }
    let mut day = this_month;
    while day <= today {
        rows.push(cost_row(project, account, day, "Amazon EC2", 8.0));
        rows.push(cost_row(project, account, day, "Amazon S3", 2.0));
        day += Duration::days(1);
    }
    // Another project's costs are never counted.
    rows.push(cost_row(other, Uuid::new_v4(), today, "Amazon EC2", 5000.0));
    insert_costs(&clickhouse, &rows).await?;
    let budget = seed_budget(&pool, project, "allAccounts", None).await?;
    let group = seed_cost_group(&pool, project).await?;
    let group_budget = seed_budget(&pool, project, "costGroup", Some(group)).await?;

    let (resolver, router) = budget_routes(&pool, &clickhouse, project);
    let viewer = bearer(&resolver, project, Uuid::new_v4(), "CloudViewer")?;
    let stranger = bearer(&resolver, project, Uuid::new_v4(), "ReadIncident")?;

    // The budget's page.
    let spend = format!("/cloud-budget/{budget}/spend");
    let (status, page) = post(&router, &spend, &viewer, project, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    let days_so_far = f64::from(today.day());
    assert_eq!(page["budgetId"], budget.to_string());
    assert_eq!(page["currency"], "USD");
    assert_eq!(page["basis"], "billed");
    assert_eq!(page["period"]["period"], "month");
    assert_eq!(
        page["period"]["months"],
        json!([this_month.format("%Y-%m").to_string()])
    );
    assert_eq!(page["window"]["isPlanMonth"], false);
    assert!(close(&page["amount"], 1000.0), "{page}");
    assert!(close(&page["spentThisMonth"], 10.0 * days_so_far), "{page}");
    assert!(
        close(&page["spentThisPeriod"], 10.0 * days_so_far),
        "{page}"
    );
    assert_eq!(page["plannedToDate"], Value::Null);
    let days = page["days"].as_array().cloned().unwrap_or_default();
    assert_eq!(days.len(), today.day() as usize);
    assert!(
        days.iter().all(|day| close(&day["amount"], 10.0)),
        "{days:?}"
    );
    let history = page["history"].as_array().cloned().unwrap_or_default();
    assert_eq!(history.len(), 4, "{history:?}");
    assert!(close(&history[0]["amount"], 300.0), "{history:?}");
    assert!(close(&history[3]["amount"], 330.0), "{history:?}");
    assert_eq!(page["forecast"]["method"], "trend");
    assert_eq!(page["forecast"]["monthsOfHistory"], 4);
    let months = page["forecast"]["months"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(months.len(), 4 + 1 + 12, "{months:?}");
    assert_eq!(months[4]["kind"], "current");
    assert_eq!(months[5]["kind"], "forecast");
    assert!(
        months[5]["low"].as_f64() < months[5]["amount"].as_f64(),
        "{months:?}"
    );
    assert!(
        months[5]["high"].as_f64() > months[5]["amount"].as_f64(),
        "{months:?}"
    );
    assert_eq!(page["topServices"][0]["service"], "Amazon EC2");
    assert!(
        close(&page["topServices"][0]["amount"], 8.0 * days_so_far),
        "{page}"
    );
    assert_eq!(page["months"][0]["kind"], "current");

    // A scope's forecast: three months ahead, and a what-if from the second of them.
    let next = |count: u32| -> String {
        let mut month = this_month;
        for _ in 0..count {
            month = first_of_month(month + Duration::days(32));
        }
        month.format("%Y-%m").to_string()
    };
    let asked = json!({"scope": "allAccounts", "basis": "billed", "monthsAhead": 3});
    let (status, plain) = post(&router, "/cloud-budget/forecast", &viewer, project, asked).await?;
    assert_eq!(status, StatusCode::OK, "{plain}");
    assert_eq!(plain["scope"], "allAccounts");
    assert_eq!(plain["currency"], "USD");
    let plain_months = plain["forecast"]["months"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(plain_months.len(), 4 + 1 + 3, "{plain_months:?}");
    let what_if = json!({
        "scope": "allAccounts", "basis": "billed", "monthsAhead": 3,
        "growth": {"percent": 20, "fromMonth": next(2)},
    });
    let (status, grown) =
        post(&router, "/cloud-budget/forecast", &viewer, project, what_if).await?;
    assert_eq!(status, StatusCode::OK, "{grown}");
    let grown_months = grown["forecast"]["months"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(grown["forecast"]["growth"]["percent"], 20);
    assert_eq!(
        grown_months[5]["amount"], plain_months[5]["amount"],
        "the first month ahead is as forecast"
    );
    let scaled = plain_months[6]["amount"].as_f64().unwrap_or_default() * 1.2;
    assert!(
        close(&grown_months[6]["amount"], (scaled * 100.0).round() / 100.0),
        "{grown_months:?}"
    );
    let (status, refused) = post(
        &router,
        "/cloud-budget/forecast",
        &viewer,
        project,
        json!({"monthsAhead": 25}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");

    // A cost group's budget and forecast: what the group is charged, its rule's EC2 alone.
    let group_spend = format!("/cloud-budget/{group_budget}/spend");
    let (status, page) = post(&router, &group_spend, &viewer, project, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert!(close(&page["spentThisMonth"], 8.0 * days_so_far), "{page}");
    assert_eq!(page["history"].as_array().map(Vec::len), Some(4), "{page}");
    assert_eq!(page["topServices"].as_array().map(Vec::len), Some(1));
    assert_eq!(page["topServices"][0]["service"], "Amazon EC2");
    let (status, forecast) = post(
        &router,
        "/cloud-budget/forecast",
        &viewer,
        project,
        json!({"scope": "costGroup", "cloudCostGroupId": group.to_string(), "basis": "billed",
            "monthsAhead": 3}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{forecast}");
    assert_eq!(forecast["scope"], "costGroup");
    assert_eq!(forecast["forecast"]["method"], "trend");
    // A group that is not the project's is no one's here.
    let (status, refused) = post(
        &router,
        "/cloud-budget/forecast",
        &viewer,
        project,
        json!({"scope": "costGroup", "cloudCostGroupId": Uuid::new_v4().to_string()}),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");

    // Someone who may not read costs is refused, and reads nothing.
    let (status, refused) = post(
        &router,
        "/cloud-budget/forecast",
        &stranger,
        project,
        json!({}),
    )
    .await?;
    assert!(status.is_client_error(), "{status} {refused}");
    assert!(refused.get("forecast").is_none(), "{refused}");
    let (status, refused) = post(&router, &spend, &stranger, project, json!({})).await?;
    assert!(status.is_client_error(), "{status} {refused}");
    assert!(refused.get("spentThisMonth").is_none(), "{refused}");
    Ok(())
}

/// What a budget's page says of the months it is checked over: what they may cost, what they
/// cost so far, and the first and the last of them.
async fn page_says(
    router: &Router,
    viewer: &str,
    project: Uuid,
    budget: Uuid,
) -> Result<(f64, f64, String, String), AnyError> {
    let uri = format!("/cloud-budget/{budget}/spend");
    let (status, page) = post(router, &uri, viewer, project, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    let window = &page["window"];
    let spent = if window["isPlanMonth"] == json!(true) {
        &page["spentThisMonth"]
    } else {
        &page["spentThisPeriod"]
    };
    let number = |value: &Value| value.as_f64().ok_or_else(|| format!("no number: {page}"));
    let month =
        |day: &Value| -> String { day.as_str().unwrap_or_default().chars().take(7).collect() };
    Ok((
        number(&window["amount"])?,
        number(spent)?,
        month(&window["start"]),
        month(&window["lastDay"]),
    ))
}

/// Budgets of every scope and period in one project, and the reports of every account, of one
/// account, of a cost view and of a cost group: each names the budgets for what it is of, and
/// says of each what the budget's own page says that day.
#[tokio::test]
async fn a_report_says_of_the_budgets_for_what_it_is_of_what_their_pages_say() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool, "Acme").await?;
    let (production, sandbox) = (Uuid::new_v4(), Uuid::new_v4());
    for (account, name) in [(production, "Production"), (sandbox, "Sandbox")] {
        let row = json!({
            "_id": account, "version": 1, "projectId": project, "name": name, "provider": "aws",
            "accountId": &account.simple().to_string()[..12],
            "costSummary": {"state": "reading", "currency": "USD"},
        });
        let row = row.as_object().cloned().unwrap_or_default();
        store_record(&pool, "CloudAccount", &row).await?;
    }
    let group = seed_cost_group(&pool, project).await?;
    let view: Uuid =
        sqlx::query_scalar(r#"SELECT "cloudCostViewId" FROM "CloudCostGroup" WHERE "_id" = $1"#)
            .bind(group)
            .fetch_one(&pool)
            .await?;

    // Every month before this one, EC2 cost 100 in one account and 60 in the other, and S3 40;
    // this month, each day, 8, 3 and 2.
    let today = Utc::now().date_naive();
    let mut rows = Vec::new();
    let mut spend = |day: NaiveDate, [first, second, storage]: [f64; 3]| {
        rows.push(cost_row(project, production, day, "Amazon EC2", first));
        rows.push(cost_row(project, sandbox, day, "Amazon EC2", second));
        rows.push(cost_row(project, production, day, "Amazon S3", storage));
    };
    for back in 1..=14 {
        spend(months_back(today, back), [100.0, 60.0, 40.0]);
    }
    let mut day = first_of_month(today);
    while day <= today {
        spend(day, [8.0, 3.0, 2.0]);
        day += Duration::days(1);
    }
    insert_costs(&clickhouse, &rows).await?;

    // In the order of their names: what each is for, and for how long.
    let mut budgets: BTreeMap<&str, Uuid> = BTreeMap::new();
    for (name, columns) in [
        ("1 month", json!({"monthlyAmount": 1000})),
        (
            "2 quarter",
            json!({"period": "quarter", "monthlyAmount": 900}),
        ),
        (
            "3 year from April",
            json!({"period": "year", "monthlyAmount": 9000, "fiscalYearStartMonth": 4}),
        ),
        (
            "4 year by month",
            json!({"period": "year", "monthlyAmount": 6000, "planSplit": "equal"}),
        ),
        (
            "5 production",
            json!({"scope": "account", "cloudAccountId": production, "period": "quarter",
                "monthlyAmount": 500, "costBasis": "net"}),
        ),
        (
            "6 sandbox",
            json!({"scope": "account", "cloudAccountId": sandbox, "monthlyAmount": 100}),
        ),
        (
            "7 payments",
            json!({"scope": "costGroup", "cloudCostGroupId": group, "period": "year",
                "monthlyAmount": 2500}),
        ),
        (
            "8 storage",
            json!({"scope": "filter", "monthlyAmount": 50, "filterRules": [{"conditions": [
                {"field": "service", "operator": "contains", "values": ["s3"]}]}]}),
        ),
        (
            "9 in euros",
            json!({"monthlyAmount": 1000, "currency": "EUR"}),
        ),
        (
            "9 paused",
            json!({"monthlyAmount": 1000, "isEnabled": false}),
        ),
    ] {
        let id = Uuid::new_v4();
        let mut row: Map<String, Value> = columns.as_object().cloned().unwrap_or_default();
        for (column, value) in [
            ("_id", json!(id)),
            ("version", json!(1)),
            ("projectId", json!(project)),
            ("name", json!(name)),
        ] {
            row.insert(column.to_string(), value);
        }
        store_record(&pool, "CloudBudget", &row).await?;
        budgets.insert(name, id);
    }

    let (resolver, router) = budget_routes(&pool, &clickhouse, project);
    let viewer = bearer(&resolver, project, Uuid::new_v4(), "CloudViewer")?;
    let props = InteractionProps {
        tenant_id: Some(project.to_string()),
        ..InteractionProps::root()
    };
    let report = |scope: &str, period: &str| StoredReport {
        id: Uuid::new_v4().to_string(),
        project_id: project.to_string(),
        name: "Cloud costs".to_string(),
        scope: Some(scope.to_string()),
        period: Some(period.to_string()),
        cost_basis: Some("amortized".to_string()),
        cloud_account_id: Some(production.to_string()).filter(|_| scope == "Account"),
        cloud_cost_view_id: Some(view.to_string()).filter(|_| scope == "CostView"),
        cloud_cost_group_id: Some(group.to_string()).filter(|_| scope == "CostGroup"),
        ..StoredReport::default()
    };
    let budgets_of = async |report: &StoredReport| -> Result<Vec<BudgetLine>, AnyError> {
        let request = BuildRequest {
            report,
            project_name: "Acme",
            props: &props,
            at: Utc::now(),
            group_id: None,
            dashboard_url: "https://oneuptime.example/dashboard",
        };
        let sources = Sources {
            pool: &pool,
            clickhouse: &clickhouse,
        };
        Ok(build(sources, request).await?.section.budgets)
    };

    let of_everything = [
        "1 month",
        "2 quarter",
        "3 year from April",
        "4 year by month",
    ];
    for (scope, named) in [
        ("AllAccounts", of_everything.to_vec()),
        ("Account", vec!["5 production"]),
        ("CostGroup", vec!["7 payments"]),
        (
            "CostView",
            of_everything.into_iter().chain(["7 payments"]).collect(),
        ),
    ] {
        let lines = budgets_of(&report(scope, "MonthToDate")).await?;
        let names: Vec<&str> = lines.iter().map(|line| line.name.as_str()).collect();
        assert_eq!(names, named, "{scope}");
        for line in &lines {
            let said = (
                line.amount,
                line.spent,
                line.month.clone(),
                line.last_month.clone(),
            );
            let budget = *budgets.get(line.name.as_str()).ok_or("no such budget")?;
            let page = page_says(&router, &viewer, project, budget).await?;
            assert_eq!(said, page, "{scope}: {}", line.name);
            let is_of_a_group = scope == "CostView" && line.name == "7 payments";
            let group_name = is_of_a_group.then_some("Payments");
            assert_eq!(line.group_name.as_deref(), group_name, "{scope}");
        }
    }

    // What they come to, on the basis of each: the group's year is its EC2 alone.
    let days = f64::from(today.day());
    let of = async |scope: &str, name: &str| -> Result<(f64, f64), AnyError> {
        let lines = budgets_of(&report(scope, "MonthToDate")).await?;
        let line = lines.iter().find(|line| line.name == name);
        line.map(|line| (line.spent, line.amount))
            .ok_or_else(|| format!("{scope} names no {name}").into())
    };
    let cents = |amount: f64| (amount * 100.0).round() / 100.0;
    let (spent, amount) = of("CostView", "4 year by month").await?;
    assert_eq!((spent, amount), (cents(13.0 * days * 0.9), 500.0));
    let (spent, amount) = of("CostGroup", "7 payments").await?;
    let year = f64::from(today.month0()) * 160.0 + days * 11.0;
    assert_eq!((spent, amount), (cents(year * 0.9), 2500.0));

    // Last month's report says the month as it ended.
    let lines = budgets_of(&report("AllAccounts", "LastMonth")).await?;
    let last_month = months_back(today, 1).format("%Y-%m").to_string();
    let first = lines.first().ok_or("no budget")?;
    assert_eq!(first.name, "1 month");
    assert_eq!((first.spent, first.amount), (180.0, 1000.0));
    assert_eq!(
        (&first.month, &first.last_month),
        (&last_month, &last_month)
    );
    Ok(())
}
