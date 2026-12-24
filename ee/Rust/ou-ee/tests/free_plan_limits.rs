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
    ACTIVE_MONITOR_USAGE_REPORT_JOB, MONITOR_TABLE, STATUS_PAGE_SUBSCRIBER_TABLE,
    STATUS_PAGE_TABLE, TELEMETRY_INGESTION_KEY_TABLE,
};
use ou_jobs::PgJobQueue;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,plan_free_m,plan_free_y,0,0,0,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,plan_growth_m,plan_growth_y,22,220,2,0",
        ),
    ])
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

async fn create_monitor(
    service: &PgService,
    project: Uuid,
    status: Uuid,
    name: &str,
) -> Result<(), DbError> {
    let table = find_table(MONITOR_TABLE).ok_or(DbError::BadData("Monitor".into()))?;
    let mut row = PgRow::new();
    row.insert("projectId".into(), json!(project));
    row.insert("name".into(), json!(name));
    row.insert("slug".into(), json!(name));
    row.insert("monitorType".into(), json!("Website"));
    row.insert("currentMonitorStatusId".into(), json!(status));
    service
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
        .map(drop)
}

/// A project is served while a failed payment is tried again, and not once its subscription has
/// ended (#17243).
#[tokio::test]
async fn a_project_adds_until_its_subscription_has_ended() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans(),
        ..BillingHookRuntime::default()
    }));
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let service = service_on(&pool, runtime)?;
    let project = free_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "planName" = 'Growth', "paymentProviderPlanId" = 'plan_growth_m'
           WHERE _id = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let up: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority)
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    let page = create_status_page(&service, project, "Standing").await?;
    let mut number = 0;
    for column in [
        "paymentProviderSubscriptionStatus",
        "paymentProviderMeteredSubscriptionStatus",
    ] {
        for (status, adds) in [
            ("past_due", true),
            ("expired", false),
            ("paused", false),
            ("active", true),
        ] {
            let set = format!(r#"UPDATE "Project" SET "{column}" = $2 WHERE _id = $1"#);
            sqlx::query(sqlx::AssertSqlSafe(set))
                .bind(project)
                .bind(status)
                .execute(&pool)
                .await?;
            number += 1;
            let added = [
                create_status_page(&service, project, &format!("page-{number}"))
                    .await
                    .map(drop),
                create_subscriber(&service, project, &page, &format!("r{number}@free.test")).await,
                create_monitor(&service, project, up, &format!("monitor-{number}")).await,
            ];
            for (added, what) in added.iter().zip(["page", "subscriber", "monitor"]) {
                assert_eq!(added.is_ok(), adds, "{what} {column} {status}: {added:?}");
            }
        }
    }
    Ok(())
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
        ..BillingHookRuntime::default()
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

#[tokio::test]
async fn a4_t1_04_monitor_and_telemetry_key_update_hooks_enforce_payg_unpaid_and_monitor_cap(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,plan_free_m,plan_free_y,0,0,0,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,plan_growth_m,plan_growth_y,22,220,2,0",
        ),
    ]);
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: None,
        cache: None,
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans.clone(),
        ..BillingHookRuntime::default()
    }));
    let service = service_on(&pool, Arc::clone(&runtime))?;
    let mon_table = find_table(MONITOR_TABLE).ok_or("Monitor table")?;
    let key_table = find_table(TELEMETRY_INGESTION_KEY_TABLE).ok_or("TelemetryIngestionKey")?;
    let root = InteractionProps::root();

    // Seed a Free project WITHOUT a payment method.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "planName", "paymentProviderPlanId",
            "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt",
            "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'PaygUpdateOrg', $2, 'Free', 'plan_free_m', false, NOW(), 'active')"#,
    )
    .bind(project_id)
    .bind(format!("payg-upd-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .execute(&pool)
    .await?;

    let api_mon_id = Uuid::new_v4();
    let manual_mon_id = Uuid::new_v4();
    for (mid, name, slug, mtype, disabled, archived) in [
        (api_mon_id, "API Mon", "api-mon", "API", true, true),
        (
            manual_mon_id,
            "Manual Mon",
            "manual-mon",
            "Manual",
            true,
            true,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor"
               (_id, version, "projectId", name, slug, "monitorType",
                "currentMonitorStatusId", "disableActiveMonitoring", "isArchived")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
        )
        .bind(mid)
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(mtype)
        .bind(status_id)
        .bind(disabled)
        .bind(archived)
        .execute(&pool)
        .await?;
    }

    let key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryIngestionKey"
           (_id, version, "projectId", name, "secretKey", "isEnabled")
           VALUES ($1, 1, $2, 'Key1', $3, false)"#,
    )
    .bind(key_id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // 1. Without a payment method: enabling/unarchiving/promoting non-Manual monitors is refused with 402!
    for patch in [
        PgRow::from_iter([("disableActiveMonitoring".into(), json!(false))]),
        PgRow::from_iter([("isArchived".into(), json!(false))]),
        PgRow::from_iter([("monitorType".into(), json!("Website"))]),
    ] {
        let res = service
            .update_one_by_id(mon_table, api_mon_id, patch, None, &root)
            .await;
        assert!(
            matches!(res, Err(DbError::PaymentRequired(_))),
            "expected PAYG 402 on monitor update without card, got {res:?}"
        );
    }
    // Promoting a Manual monitor to Website without a payment method is also refused with 402!
    let promote_no_card = service
        .update_one_by_id(
            mon_table,
            manual_mon_id,
            PgRow::from_iter([("monitorType".into(), json!("Website"))]),
            None,
            &root,
        )
        .await;
    assert!(matches!(promote_no_card, Err(DbError::PaymentRequired(_))));

    // Unarchiving a Manual monitor (stays Manual), archiving an API monitor, and renaming are ALLOWED!
    assert_eq!(
        service
            .update_one_by_id(
                mon_table,
                manual_mon_id,
                PgRow::from_iter([("isArchived".into(), json!(false))]),
                None,
                &root,
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .update_one_by_id(
                mon_table,
                api_mon_id,
                PgRow::from_iter([("isArchived".into(), json!(true))]),
                None,
                &root,
            )
            .await?,
        1
    );
    assert_eq!(
        service
            .update_one_by_id(
                mon_table,
                api_mon_id,
                PgRow::from_iter([("name".into(), json!("API Mon Renamed"))]),
                None,
                &root,
            )
            .await?,
        1
    );

    // TelemetryIngestionKey: re-enabling without card -> 402; renaming/disabling -> allowed!
    let enable_key_no_card = service
        .update_one_by_id(
            key_table,
            key_id,
            PgRow::from_iter([("isEnabled".into(), json!(true))]),
            None,
            &root,
        )
        .await;
    assert!(matches!(
        enable_key_no_card,
        Err(DbError::PaymentRequired(_))
    ));
    assert_eq!(
        service
            .update_one_by_id(
                key_table,
                key_id,
                PgRow::from_iter([("name".into(), json!("Key1 Renamed"))]),
                None,
                &root,
            )
            .await?,
        1
    );

    // 2. Add a valid payment method, mark subscription UNPAID -> monitor activation is refused!
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderHasPaymentMethod" = true,
               "paymentProviderPaymentMethodReadAt" = NOW(),
               "paymentProviderSubscriptionStatus" = 'unpaid'
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let unpaid_res = service
        .update_one_by_id(
            mon_table,
            api_mon_id,
            PgRow::from_iter([("disableActiveMonitoring".into(), json!(false))]),
            None,
            &root,
        )
        .await;
    assert!(
        matches!(&unpaid_res, Err(DbError::BadData(msg)) if msg.contains("Your subscription is unpaid")),
        "expected unpaid subscription refusal, got {unpaid_res:?}"
    );

    // 3. Mark subscription active, set activeMonitorsLimit = 1 (api_mon_id already occupies 1 active slot):
    //    promoting manual_mon_id from Manual -> Website exceeds active monitor cap!
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderSubscriptionStatus" = 'active',
               "activeMonitorsLimit" = 1
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let cap_res = service
        .update_one_by_id(
            mon_table,
            manual_mon_id,
            PgRow::from_iter([("monitorType".into(), json!("Website"))]),
            None,
            &root,
        )
        .await;
    assert!(
        matches!(&cap_res, Err(DbError::BadData(msg)) if msg.contains("active monitor")),
        "expected active monitor cap refusal, got {cap_res:?}"
    );

    // 4. Raise activeMonitorsLimit = 2 -> promoting manual_mon_id succeeds and enqueues usage report;
    //    re-enabling TelemetryIngestionKey also succeeds!
    sqlx::query(r#"UPDATE "Project" SET "activeMonitorsLimit" = 2 WHERE _id = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    assert_eq!(
        service
            .update_one_by_id(
                mon_table,
                manual_mon_id,
                PgRow::from_iter([("monitorType".into(), json!("Website"))]),
                None,
                &root,
            )
            .await?,
        1
    );
    let queued: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(ACTIVE_MONITOR_USAGE_REPORT_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(queued, 1);

    assert_eq!(
        service
            .update_one_by_id(
                key_table,
                key_id,
                PgRow::from_iter([("isEnabled".into(), json!(true))]),
                None,
                &root,
            )
            .await?,
        1
    );

    // 5. Billing disabled skips both update hooks.
    runtime.set(BillingHookRuntime {
        is_billing_enabled: false,
        pool: Some(pool.clone()),
        provider: None,
        cache: None,
        semaphore: Arc::new(Semaphore::in_process()),
        plans,
        ..BillingHookRuntime::default()
    });
    assert_eq!(
        service
            .update_one_by_id(
                key_table,
                key_id,
                PgRow::from_iter([("isEnabled".into(), json!(true))]),
                None,
                &root,
            )
            .await?,
        1
    );
    Ok(())
}
