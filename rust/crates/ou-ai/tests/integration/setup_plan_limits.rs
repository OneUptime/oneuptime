//! What the project's plan says to a plan of setup actions, before its card is shown (#15375,
//! Node's `readMonitorPlanRefusal` and `StatusPageService.getCreateRefusal`), on PostgreSQL: a
//! project on OneUptime Cloud's Free plan with no room, or no payment method, is told so, in
//! the words a create gives, and an install without billing never is.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::agentic::ObservabilityToolExecutor;
use ou_ai::setup_actions::plan_limits::{
    read_monitor_plan_refusal, read_status_page_plan_refusal, PlanLimits,
};
use ou_ai::setup_actions::status_page::PublishStatusPage;
use ou_ai::setup_actions::website::SetUpWebsiteMonitoring;
use ou_ai::setup_actions::{check_before_approval, PlannedCall, SetupActionContext, ToolRefusal};
use ou_ai::toolbox::{PgClickHouseToolExecutor, ToolCallerContext};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    InteractionProps, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission, UserType,
};
use ou_telemetry::ingestion_keys::{
    IngestionKeyError, PayAsYouGo, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Pay as you go, answered as told.
#[derive(Debug)]
struct PayAsYouGoSays(bool);

#[async_trait]
impl PayAsYouGo for PayAsYouGoSays {
    async fn require(&self, _project_id: &str) -> Result<(), IngestionKeyError> {
        if self.0 {
            Ok(())
        } else {
            Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ))
        }
    }
}

/// A project, and its owner, signed in to it.
async fn seed(
    pool: &PgPool,
    active_monitors_limit: Option<i32>,
) -> Result<(Uuid, Uuid), Box<dyn std::error::Error>> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "activeMonitorsLimit")
           VALUES ($1, 1, 'Plan limits', $2, $3)"#,
    )
    .bind(project)
    .bind(format!("plan-limits-{project}"))
    .bind(active_monitors_limit)
    .execute(pool)
    .await?;
    let user = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, $2, $2)"#)
        .bind(user)
        .bind(format!("plan-limits-{user}@example.test"))
        .execute(pool)
        .await?;
    Ok((project, user))
}

/// The statuses and severities a new monitor's criteria name; the operational status's id.
async fn seed_monitor_statuses(
    pool: &PgPool,
    project: Uuid,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    let slug = |prefix: &str| format!("{prefix}-{}", Uuid::new_v4().simple());
    let mut operational_status = Uuid::nil();
    for (name, operational, offline, priority) in
        [("Operational", true, false, 1), ("Offline", false, true, 2)]
    {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", "isOfflineState", priority)
               VALUES (1, $1, $2, $3, '#22c55e', $4, $5, $6) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(slug(name))
        .bind(operational)
        .bind(offline)
        .bind(priority)
        .fetch_one(pool)
        .await?;
        if operational {
            operational_status = id;
        }
    }
    for table in ["IncidentSeverity", "AlertSeverity"] {
        let sql = format!(
            r#"INSERT INTO "{table}" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'High', $2, '#ef4444', 1)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project)
            .bind(slug(table))
            .execute(pool)
            .await?;
    }
    Ok(operational_status)
}

async fn add_monitors(
    pool: &PgPool,
    project: Uuid,
    status: Uuid,
    kind: &str,
    count: usize,
) -> TestResult {
    for _ in 0..count {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
               VALUES ($1, 1, $2, $3, $3, $4, $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(format!("monitor-{id}"))
        .bind(kind)
        .bind(status)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn owner(project: Uuid, user: Uuid, plan: Option<PlanType>) -> InteractionProps {
    let mut props = InteractionProps::root();
    props.is_root = false;
    props.user_type = UserType::User;
    props.user_id = Some(user.to_string());
    props.tenant_id = Some(project.to_string());
    props.current_plan = plan;
    let mut access = HashMap::new();
    access.insert(
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props.user_tenant_access_permission = access;
    props
}

fn call(name: &str, arguments: Value) -> PlannedCall {
    PlannedCall {
        name: name.to_string(),
        arguments: arguments.as_object().cloned().unwrap_or_default(),
    }
}

/// What a setup action is run with, for a project that pays as it goes or not.
pub(crate) fn context(
    pool: &PgPool,
    project: Uuid,
    props: InteractionProps,
    billing_enabled: bool,
    pays: bool,
    planned: Vec<PlannedCall>,
) -> SetupActionContext {
    SetupActionContext {
        project_id: project,
        conversation: None,
        props,
        service: Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        pool: pool.clone(),
        language: Some("en"),
        planned,
        billing_enabled,
        products: None,
        public_origin: None,
        plan_limits: PlanLimits {
            pay_as_you_go: Some(Arc::new(PayAsYouGoSays(pays))),
            free_plan_active_monitors: 3,
            free_plan_status_pages: 1,
        },
        is_outside_chat: false,
        enterprise_features: None,
        page: None,
        project_llm: None,
        records_seen: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_free_plan_with_no_room_for_the_plans_monitors_is_told_before_the_card() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, user) = seed(&pool, None).await?;
    let status = seed_monitor_statuses(&pool, project).await?;
    add_monitors(&pool, project, status, "Website", 2).await?;
    // A Manual monitor is free, and never counted.
    add_monitors(&pool, project, status, "Manual", 4).await?;
    let props = owner(project, user, Some(PlanType::Free));
    let two = vec![
        call(
            "set_up_website_monitoring",
            json!({ "address": "example.com" }),
        ),
        call(
            "set_up_monitor",
            json!({ "kind": "port", "address": "db.internal", "port": 5432 }),
        ),
    ];

    // Room for one more, not two.
    let refusal = read_monitor_plan_refusal(&context(
        &pool,
        project,
        props.clone(),
        true,
        true,
        two.clone(),
    ))
    .await?;
    assert_eq!(
        refusal.as_deref(),
        Some("This project has 2 active monitors and the Free plan allows 3, so it has room for 1 more, not 2. Upgrade the plan in Project Settings > Billing and Invoices > Billing to add more. Manual monitors do not count towards the limit; monitors that are turned off or archived do.")
    );
    // One fits.
    assert_eq!(
        read_monitor_plan_refusal(&context(
            &pool,
            project,
            props.clone(),
            true,
            true,
            two[..1].to_vec()
        ))
        .await?,
        None
    );
    // Without a payment method, a monitor that runs checks is not proposed at all.
    assert_eq!(
        read_monitor_plan_refusal(&context(
            &pool,
            project,
            props.clone(),
            true,
            false,
            two.clone()
        ))
        .await?
        .as_deref(),
        Some(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE)
    );
    // A paid plan has no Free plan limit, and an install without billing no limit at all.
    let paid = owner(project, user, Some(PlanType::Growth));
    assert_eq!(
        read_monitor_plan_refusal(&context(&pool, project, paid, true, true, two.clone())).await?,
        None
    );
    assert_eq!(
        read_monitor_plan_refusal(&context(
            &pool,
            project,
            props.clone(),
            false,
            false,
            two.clone()
        ))
        .await?,
        None
    );

    // Through the action's own check, before any card: the model is told, in these words.
    let ctx = context(&pool, project, props, true, true, two);
    let args: Map<String, Value> = json!({ "address": "example.com" })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let refused = check_before_approval(&SetUpWebsiteMonitoring, &args, &ctx)
        .await
        .ok_or("the monitor is refused before its card")?;
    assert_eq!(refused.refusal, Some(ToolRefusal::Plan));
    assert!(
        refused.text_for_llm.starts_with(
            "Nothing proposed: the project's plan does not allow it now. This project has 2 active monitors and the Free plan allows 3"
        ),
        "{}",
        refused.text_for_llm
    );
    assert!(refused
        .text_for_llm
        .ends_with("Tell the person what is needed, in these words."));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_projects_own_limit_holds_on_a_paid_plan() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, user) = seed(&pool, Some(1)).await?;
    let status = seed_monitor_statuses(&pool, project).await?;
    add_monitors(&pool, project, status, "API", 1).await?;
    let props = owner(project, user, Some(PlanType::Growth));
    let refusal = read_monitor_plan_refusal(&context(
        &pool,
        project,
        props,
        true,
        true,
        vec![call(
            "set_up_website_monitoring",
            json!({ "address": "api.example.com" }),
        )],
    ))
    .await?;
    assert!(
        refusal.as_deref().is_some_and(|text| text
            .starts_with("This project has reached its plan's limit of 1 active monitor")),
        "{refusal:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_free_plan_with_its_status_page_is_told_before_the_card() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, user) = seed(&pool, None).await?;
    let props = owner(project, user, Some(PlanType::Free));
    let page = vec![call(
        "publish_status_page",
        json!({ "name": "Status", "monitors": ["x"] }),
    )];
    assert_eq!(
        read_status_page_plan_refusal(&context(
            &pool,
            project,
            props.clone(),
            true,
            true,
            page.clone()
        ))
        .await?,
        None
    );
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Existing', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(format!("existing-{project}"))
    .execute(&pool)
    .await?;
    let ctx = context(&pool, project, props.clone(), true, true, page.clone());
    assert_eq!(
        read_status_page_plan_refusal(&ctx).await?.as_deref(),
        Some("You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.")
    );
    let args: Map<String, Value> = json!({ "name": "Status", "monitors": ["x"] })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let refused = check_before_approval(&PublishStatusPage, &args, &ctx)
        .await
        .ok_or("the status page is refused before its card")?;
    assert_eq!(refused.refusal, Some(ToolRefusal::Plan));
    assert_eq!(
        refused.text_for_llm,
        "Nothing proposed: the project's plan does not allow another status page now. You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages. Tell the person what is needed, in these words. A status page the project has already can show the monitor: add_monitors_to_status_page adds it."
    );
    // An unpaid subscription adds none, on any plan.
    let mut unpaid = owner(project, user, Some(PlanType::Growth));
    unpaid.is_subscription_unpaid = true;
    assert_eq!(
        read_status_page_plan_refusal(&context(&pool, project, unpaid, true, true, page.clone()))
            .await?
            .as_deref(),
        Some("Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.")
    );
    // Without billing, nothing is limited.
    assert_eq!(
        read_status_page_plan_refusal(&context(&pool, project, props, false, true, page)).await?,
        None
    );
    Ok(())
}

/// Regression for #16410: `PgClickHouseToolExecutor::writer_context` forwards live
/// `billing_enabled`, `ServerProducts`, `public_origin`, and `PlanLimits` so setup actions
/// dispatched through `run_setup_action` enforce Free-plan caps and disabled-product switches.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn toolbox_run_setup_action_enforces_billing_plan_limits_and_server_products() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (project, user) = seed(&pool, Some(1)).await?;
    let operational = seed_monitor_statuses(&pool, project).await?;
    add_monitors(&pool, project, operational, "Website", 1).await?;
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Existing Status', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(format!("existing-sp-{project}"))
    .execute(&pool)
    .await?;

    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let free_owner = owner(project, user, Some(PlanType::Free));
    let caller = ToolCallerContext {
        project_id: project,
        user_id: Some(user),
        ai_run_id: None,
        allow_mutations: true,
        shared_report_of: None,
    };

    // 1. Billing enabled on Free plan at cap -> publish_status_page is refused!
    let billed_exec = PgClickHouseToolExecutor::new(pool.clone(), None, caller.clone())
        .with_record_writer(Arc::clone(&pg_service), free_owner.clone())
        .with_billing_enabled(true)
        .with_public_origin(Some("https://status.example.test".to_string()))
        .with_plan_limits(PlanLimits {
            pay_as_you_go: Some(Arc::new(PayAsYouGoSays(true))),
            ..PlanLimits::default()
        });
    let sp_args: Map<String, Value> = json!({ "name": "Second Status", "monitors": ["x"] })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let sp_outcome = billed_exec
        .execute_observability_tool(&project.to_string(), "publish_status_page", &sp_args)
        .await
        .map_err(|e| format!("publish_status_page: {e}"))?;
    assert!(!sp_outcome.success, "expected plan refusal: {sp_outcome:?}");
    assert!(
        sp_outcome
            .text
            .contains("maximum allowed status page limit for the free plan"),
        "unexpected refusal text: {}",
        sp_outcome.text
    );
    let sp_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "StatusPage" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sp_count, 1, "no second status page may be created");

    // 2. Billing enabled on Free plan at activeMonitorsLimit=1 -> set_up_website_monitoring refused!
    let mon_args: Map<String, Value> = json!({ "name": "Second Site", "address": "example.com" })
        .as_object()
        .cloned()
        .unwrap_or_default();
    let mon_outcome = billed_exec
        .execute_observability_tool(&project.to_string(), "set_up_website_monitoring", &mon_args)
        .await
        .map_err(|e| format!("set_up_website_monitoring: {e}"))?;
    assert!(
        !mon_outcome.success,
        "expected monitor cap refusal: {mon_outcome:?}"
    );
    assert!(
        mon_outcome
            .text
            .contains("reached its plan's limit of 1 active monitor"),
        "unexpected monitor refusal text: {}",
        mon_outcome.text
    );

    // 3. ServerProducts disables StatusPage -> publish_status_page refused even with billing off!
    let monitors_only = ServerProducts::new(Arc::clone(&pg_service), "monitors", false);
    let product_gated_exec = PgClickHouseToolExecutor::new(pool.clone(), None, caller)
        .with_record_writer(Arc::clone(&pg_service), free_owner)
        .with_billing_enabled(false)
        .with_server_products(Some(monitors_only));
    let prod_outcome = product_gated_exec
        .execute_observability_tool(&project.to_string(), "publish_status_page", &sp_args)
        .await
        .map_err(|e| format!("publish_status_page (product off): {e}"))?;
    assert!(
        !prod_outcome.success,
        "expected product-off refusal: {prod_outcome:?}"
    );
    assert!(
        prod_outcome.text.contains("Not done:"),
        "expected product-off message: {}",
        prod_outcome.text
    );

    Ok(())
}
