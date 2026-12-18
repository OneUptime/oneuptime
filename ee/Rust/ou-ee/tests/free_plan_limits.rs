//! `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN` and
//! `ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN` hold a project on the Free plan
//! to the number set, as Node's `StatusPageService` and
//! `StatusPageSubscriberService` held it (#14400).

use ou_billing::SubscriptionPlans;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::{EnvSource, FreePlanLimits};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    STATUS_PAGE_SUBSCRIBER_TABLE, STATUS_PAGE_TABLE,
};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([(
        "SUBSCRIPTION_PLAN_FREE",
        "Free,plan_free_m,plan_free_y,0,0,0,0",
    )])
}

async fn free_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName")
           VALUES ($1, 1, 'Free project', $2, 'Free')"#,
    )
    .bind(id)
    .bind(format!("free-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

fn service_on(
    pool: &PgPool,
    runtime: Arc<BillingHookRuntimeCell>,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, runtime)?;
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ))
}

async fn create_status_page(
    service: &PgService,
    project: Uuid,
    name: &str,
) -> Result<String, DbError> {
    let table = find_table(STATUS_PAGE_TABLE).ok_or(DbError::BadData("StatusPage".into()))?;
    let mut row = PgRow::new();
    row.insert("projectId".into(), json!(project.to_string()));
    row.insert("name".into(), json!(name));
    row.insert("slug".into(), json!(name.to_ascii_lowercase()));
    let created = service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await?;
    Ok(created.record["_id"]
        .as_str()
        .unwrap_or_default()
        .to_string())
}

async fn create_subscriber(
    service: &PgService,
    project: Uuid,
    status_page: &str,
    email: &str,
) -> Result<(), DbError> {
    let table = find_table(STATUS_PAGE_SUBSCRIBER_TABLE)
        .ok_or(DbError::BadData("StatusPageSubscriber".into()))?;
    let mut row = PgRow::new();
    row.insert("projectId".into(), json!(project.to_string()));
    row.insert("statusPageId".into(), json!(status_page));
    row.insert("subscriberEmail".into(), json!(email));
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map(|_| ())
}

#[tokio::test]
async fn a_free_project_is_held_to_the_limits_the_settings_give() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: None,
        cache: None,
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans(),
        marketplace_adapters: Default::default(),
        vercel: None,
    }));
    // Node's limits until the settings say otherwise.
    assert_eq!(runtime.free_plan_limits(), FreePlanLimits::default());
    let env = EnvSource::from_pairs([
        ("ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN", "2"),
        ("ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN", "1"),
    ]);
    runtime.set_free_plan_limits(FreePlanLimits::from_env(&env, &mut Vec::new()));
    let service = service_on(&pool, Arc::clone(&runtime))?;
    let project = free_project(&pool).await?;

    // Two status pages, where Node's default allows one; not a third.
    let page = create_status_page(&service, project, "One").await?;
    create_status_page(&service, project, "Two").await?;
    let third = create_status_page(&service, project, "Three").await;
    assert!(
        matches!(&third, Err(DbError::BadData(message)) if message.contains("maximum allowed status page limit")),
        "{third:?}"
    );

    // One subscriber, where Node's default allows a hundred.
    create_subscriber(&service, project, &page, "first@free.test").await?;
    let second = create_subscriber(&service, project, &page, "second@free.test").await;
    assert!(
        matches!(&second, Err(DbError::BadData(message)) if message.contains("maximum allowed subscriber limit")),
        "{second:?}"
    );

    // 0 allows none.
    runtime.set_free_plan_limits(FreePlanLimits {
        status_pages: 0,
        subscribers: 0,
    });
    let other = free_project(&pool).await?;
    assert!(matches!(
        create_status_page(&service, other, "None").await,
        Err(DbError::BadData(_))
    ));
    Ok(())
}
