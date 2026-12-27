//! Regression tests for `ProjectBillingHooks` writing `resellerId`, `resellerPlanId`, and
//! `resellerLicenseId` on `create_by.data` inside `on_before_create` (before `ProjectHooks`
//! runs `on_create_permitted` and before the `INSERT`).

use ou_billing::SubscriptionPlans;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor, UserGlobalAccessPermission,
};
use ou_domain_core::hooks::{ProjectBillingConfig, ProjectHooks};
use ou_ee::billing_hooks::{
    BillingHookRuntime, BillingHookRuntimeCell, ProjectBillingHooks, PROJECT_TABLE,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([(
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,plan_growth_m,plan_growth_y,22,220,2,0",
    )])
}

#[tokio::test]
async fn reseller_promo_code_sets_reseller_atomically_and_respects_telemetry_flag() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let plans = test_plans();
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans.clone(),
        ..BillingHookRuntime::default()
    }));

    // Register ProjectHooks first, then ProjectBillingHooks as additional hook, matching
    // production server wiring.
    let mut hooks = PgHookRegistry::new();
    hooks.register(
        PROJECT_TABLE,
        Arc::new(ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled: true,
            subscription_plans: plans,
            ..ProjectBillingConfig::default()
        })),
    )?;
    hooks.register_additional(PROJECT_TABLE, Arc::new(ProjectBillingHooks::new(runtime)))?;

    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let proj_table = find_table(PROJECT_TABLE).ok_or("Project table")?;

    let user_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, name, slug, "isEmailVerified")
           VALUES ($1, 1, 'buyer@reseller.test', 'Buyer', 'buyer-reseller', true)"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;

    let reseller_no_tel = Uuid::new_v4();
    let reseller_with_tel = Uuid::new_v4();
    let plan_no_tel = Uuid::new_v4();
    let plan_with_tel = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "Reseller"
               (_id, version, "resellerId", name, description, username, password, "enableTelemetryFeatures")
           VALUES
               ($1, 1, 'res-no-tel', 'Reseller No Telemetry', 'No tel', 'u1', 'p1', false),
               ($2, 1, 'res-with-tel', 'Reseller With Telemetry', 'With tel', 'u2', 'p2', true)"#,
    )
    .bind(reseller_no_tel)
    .bind(reseller_with_tel)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ResellerPlan"
               (_id, version, "resellerId", "planId", name, "planType", description, "monitorLimit", "teamMemberLimit")
           VALUES
               ($1, 1, $3, 'rp-no-tel', 'Tier 1', 'Growth', 'No tel tier', 25, 5),
               ($2, 1, $4, 'rp-with-tel', 'Tier 2', 'Growth', 'With tel tier', 50, 10)"#,
    )
    .bind(plan_no_tel)
    .bind(plan_with_tel)
    .bind(reseller_no_tel)
    .bind(reseller_with_tel)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "PromoCode"
               (_id, version, "promoCodeId", "resellerId", "resellerPlanId", "userEmail", "planType", "resellerLicenseId", "isPromoCodeUsed")
           VALUES
               ($1, 1, 'PROMO_NO_TEL', $5, $6, 'buyer@reseller.test', 'Growth', 'LIC-NO-TEL', false),
               ($2, 1, 'PROMO_WITH_TEL', $7, $8, 'buyer@reseller.test', 'Growth', 'LIC-WITH-TEL', false),
               ($3, 1, 'PROMO_ATOMIC', $5, $6, 'buyer@reseller.test', 'Growth', 'LIC-ATOMIC', false),
               ($4, 1, 'PROMO_PLAIN', NULL, NULL, 'buyer@reseller.test', 'Growth', NULL, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(reseller_no_tel)
    .bind(plan_no_tel)
    .bind(reseller_with_tel)
    .bind(plan_with_tel)
    .execute(&pool)
    .await?;

    let user_props = InteractionProps {
        user_id: Some(user_id.to_string()),
        user_global_access_permission: Some(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: vec!["User".to_string()],
        }),
        ..InteractionProps::default()
    };

    // 1. Project created with reseller whose enableTelemetryFeatures = false:
    //    resellerId / resellerPlanId / resellerLicenseId must be written atomically on INSERT
    //    AND ProjectHooks::on_create_permitted must see resellerId and skip seeding security
    //    log/telemetry sources.
    let mut row_no_tel = PgRow::new();
    row_no_tel.insert("name".into(), json!("Reseller No Tel Org"));
    row_no_tel.insert("slug".into(), json!("reseller-no-tel-org"));
    row_no_tel.insert("paymentProviderPlanId".into(), json!("plan_growth_m"));
    row_no_tel.insert("paymentProviderPromoCode".into(), json!("PROMO_NO_TEL"));
    let created_no_tel = svc
        .create(proj_table, row_no_tel, &user_props, Vec::new())
        .await?
        .record;
    let pid_no_tel = Uuid::parse_str(created_no_tel["_id"].as_str().ok_or("no pid")?)?;

    assert_eq!(
        created_no_tel
            .get("resellerId")
            .and_then(ou_db_pg::relation_id::read),
        Some(reseller_no_tel.to_string())
    );
    assert_eq!(
        created_no_tel
            .get("resellerPlanId")
            .and_then(ou_db_pg::relation_id::read),
        Some(plan_no_tel.to_string())
    );
    assert_eq!(
        created_no_tel
            .get("resellerLicenseId")
            .and_then(Value::as_str),
        Some("LIC-NO-TEL")
    );

    type StoredResellerProject = (
        Option<Uuid>,
        Option<Uuid>,
        Option<String>,
        Option<i32>,
        Option<i32>,
    );
    let stored_no_tel: StoredResellerProject = sqlx::query_as(
        r#"SELECT "resellerId", "resellerPlanId", "resellerLicenseId",
                  "activeMonitorsLimit", "seatLimit"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(pid_no_tel)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        stored_no_tel,
        (
            Some(reseller_no_tel),
            Some(plan_no_tel),
            Some("LIC-NO-TEL".to_string()),
            Some(25),
            Some(5),
        )
    );

    let log_sources_no_tel: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityLogSource" WHERE "projectId" = $1"#)
            .bind(pid_no_tel)
            .fetch_one(&pool)
            .await?;
    let tel_sources_no_tel: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityTelemetrySource" WHERE "projectId" = $1"#,
    )
    .bind(pid_no_tel)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        log_sources_no_tel, 0,
        "Reseller.enableTelemetryFeatures=false must suppress SecurityLogSource seeding"
    );
    assert_eq!(
        tel_sources_no_tel, 0,
        "Reseller.enableTelemetryFeatures=false must suppress SecurityTelemetrySource seeding"
    );

    // 2. Project created with reseller whose enableTelemetryFeatures = true:
    //    reseller fields are set atomically AND security sources ARE seeded.
    let mut row_with_tel = PgRow::new();
    row_with_tel.insert("name".into(), json!("Reseller With Tel Org"));
    row_with_tel.insert("slug".into(), json!("reseller-with-tel-org"));
    row_with_tel.insert("paymentProviderPlanId".into(), json!("plan_growth_m"));
    row_with_tel.insert("paymentProviderPromoCode".into(), json!("PROMO_WITH_TEL"));
    let created_with_tel = svc
        .create(proj_table, row_with_tel, &user_props, Vec::new())
        .await?
        .record;
    let pid_with_tel = Uuid::parse_str(created_with_tel["_id"].as_str().ok_or("no pid2")?)?;

    let log_sources_with_tel: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityLogSource" WHERE "projectId" = $1"#)
            .bind(pid_with_tel)
            .fetch_one(&pool)
            .await?;
    let tel_sources_with_tel: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityTelemetrySource" WHERE "projectId" = $1"#,
    )
    .bind(pid_with_tel)
    .fetch_one(&pool)
    .await?;
    assert!(log_sources_with_tel > 0);
    assert!(tel_sources_with_tel > 0);

    // 2b. Non-reseller promo code leaves reseller fields NULL while still redeeming cleanly.
    let mut row_plain = PgRow::new();
    row_plain.insert("name".into(), json!("Plain Promo Org"));
    row_plain.insert("slug".into(), json!("plain-promo-org"));
    row_plain.insert("paymentProviderPlanId".into(), json!("plan_growth_m"));
    row_plain.insert("paymentProviderPromoCode".into(), json!("PROMO_PLAIN"));
    let created_plain = svc
        .create(proj_table, row_plain, &user_props, Vec::new())
        .await?
        .record;
    assert_eq!(
        created_plain
            .get("resellerId")
            .and_then(ou_db_pg::relation_id::read),
        None
    );

    // 3. Atomicity: if writing resellerId on Project is rejected, the INSERT fails cleanly and
    //    leaves no orphaned Project row behind.
    sqlx::raw_sql(
        r#"ALTER TABLE "Project" ADD CONSTRAINT "block_reseller" CHECK ("resellerId" IS NULL) NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let mut row_atomic = PgRow::new();
    row_atomic.insert("name".into(), json!("Reseller Atomic Fail Org"));
    row_atomic.insert("slug".into(), json!("reseller-atomic-fail-org"));
    row_atomic.insert("paymentProviderPlanId".into(), json!("plan_growth_m"));
    row_atomic.insert("paymentProviderPromoCode".into(), json!("PROMO_ATOMIC"));
    assert!(svc
        .create(proj_table, row_atomic, &user_props, Vec::new())
        .await
        .is_err());
    let orphan_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Project" WHERE name = 'Reseller Atomic Fail Org'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(orphan_count, 0);

    Ok(())
}
