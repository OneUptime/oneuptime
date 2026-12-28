//! `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN` and
//! `ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN` hold a project on the Free plan
//! to the number set, as Node's `StatusPageService` and
//! `StatusPageSubscriberService` held it (#14400).

use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use ou_app::database::register_payg_hooks;
use ou_billing::{BillingProvider, BillingService, BillingSettings, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::{EnvSource, FreePlanLimits};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_domain_core::network_alert_policy_engine::MonitorPlanCheck;
use ou_ee::billing::{PgPayAsYouGoService, StripeBillingProvider};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    ACTIVE_MONITOR_USAGE_REPORT_JOB, MONITOR_TABLE,
};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_core_model_hooks, ModelHookDeps};
use ou_telemetry::{forget_billing_answer, CacheClock, PgBillingProjectAdmission, SystemClock};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::IntoFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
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

const STATUS_PAGE_TABLE: &str = "StatusPage";
const STATUS_PAGE_SUBSCRIBER_TABLE: &str = "StatusPageSubscriber";
const TELEMETRY_INGESTION_KEY_TABLE: &str = "TelemetryIngestionKey";

async fn free_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "paymentProviderPlanId")
           VALUES ($1, 1, 'Free project', $2, 'Free', 'plan_free_m')"#,
    )
    .bind(id)
    .bind(format!("free-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Builds a `PgService` wired with the real unified hook stack (`ou-model-hooks` + `ou-app` PAYG
/// & `ActiveMonitorLimit` + `ou-ee` billing job hooks, `#21811`).
fn service_on(
    pool: &PgPool,
    runtime: Arc<BillingHookRuntimeCell>,
    free_limits: FreePlanLimits,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let snap = runtime.get();
    let mut hooks = PgHookRegistry::new();
    let deps = ModelHookDeps::default()
        .with_billing_enabled(snap.is_billing_enabled)
        .with_postgres(pool.clone())
        .with_free_plan_limits(free_limits);
    register_core_model_hooks(&mut hooks, &deps)?;
    if snap.is_billing_enabled {
        let billing_service = snap.provider.as_ref().map(|provider| {
            Arc::new(BillingService::new(
                BillingSettings {
                    enabled: true,
                    ..BillingSettings::default()
                },
                Some(Arc::clone(provider)),
            ))
        });
        let admission = Arc::new(PgBillingProjectAdmission::new(
            pool.clone(),
            true,
            snap.plans.clone(),
            billing_service,
            snap.cache.clone(),
            Arc::new(SystemClock) as Arc<dyn CacheClock>,
        ));
        let monitor_plans = MonitorPlanCheck::new(
            true,
            snap.plans.clone(),
            usize::try_from(free_limits.active_monitors).unwrap_or(usize::MAX),
        );
        register_payg_hooks(&mut hooks, admission, monitor_plans)?;
    }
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
    let service = service_on(&pool, runtime, FreePlanLimits::default())?;
    let project = free_project(&pool).await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "planName" = 'Growth', "paymentProviderPlanId" = 'plan_growth_m',
               "paymentProviderHasPaymentMethod" = true,
               "paymentProviderPaymentMethodReadAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let up: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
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
    let env = EnvSource::from_pairs([
        ("ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN", "2"),
        ("ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN", "1"),
    ]);
    let limits = FreePlanLimits::from_env(&env, &mut Vec::new());
    let service = service_on(&pool, Arc::clone(&runtime), limits)?;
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
    let zero_service = service_on(
        &pool,
        Arc::clone(&runtime),
        FreePlanLimits {
            active_monitors: 0,
            status_pages: 0,
            subscribers: 0,
        },
    )?;
    let other = free_project(&pool).await?;
    assert!(matches!(
        create_status_page(&zero_service, other, "None").await,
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
    let service = service_on(&pool, Arc::clone(&runtime), FreePlanLimits::default())?;
    let mon_table = find_table(MONITOR_TABLE).ok_or("Monitor table")?;
    let key_table = find_table(TELEMETRY_INGESTION_KEY_TABLE).ok_or("TelemetryIngestionKey")?;
    let root = InteractionProps::root();

    // Seed a Free project WITHOUT a payment method.
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "planName", "paymentProviderPlanId",
            "paymentProviderCustomerId", "paymentProviderHasPaymentMethod",
            "paymentProviderPaymentMethodReadAt", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'PaygUpdateOrg', $2, 'Free', 'plan_free_m', 'cus_payg_upd', false, NOW(), 'active')"#,
    )
    .bind(project_id)
    .bind(format!("payg-upd-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1, true)"#,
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
    let billing_off_service = service_on(&pool, Arc::clone(&runtime), FreePlanLimits::default())?;
    assert_eq!(
        billing_off_service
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

#[derive(Clone, Default)]
struct CountingStripe {
    cards_by_customer: Arc<Mutex<HashMap<String, Vec<String>>>>,
    payment_method_calls: Arc<AtomicUsize>,
}

impl CountingStripe {
    fn set_cards(&self, customer: &str, cards: &[&str]) {
        self.cards_by_customer.lock().insert(
            customer.to_string(),
            cards.iter().map(|id| (*id).to_string()).collect(),
        );
    }

    fn take_payment_method_calls(&self) -> usize {
        self.payment_method_calls.swap(0, Ordering::SeqCst)
    }

    async fn serve(&self) -> Result<String, std::io::Error> {
        let app = Router::new()
            .fallback(counting_stripe_handler)
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{addr}/v1"))
    }
}

async fn counting_stripe_handler(
    State(stripe): State<CountingStripe>,
    request: Request,
) -> Response {
    if request.uri().path() == "/v1/payment_methods" {
        let params: HashMap<String, String> =
            url::form_urlencoded::parse(request.uri().query().unwrap_or_default().as_bytes())
                .into_owned()
                .collect();
        let is_card = params.get("type").is_some_and(|kind| kind == "card");
        if is_card {
            stripe.payment_method_calls.fetch_add(1, Ordering::SeqCst);
        }
        let customer = params
            .get("customer")
            .map(String::as_str)
            .unwrap_or_default();
        let cards = stripe
            .cards_by_customer
            .lock()
            .get(customer)
            .cloned()
            .unwrap_or_default();
        let data: Vec<Value> = cards
            .iter()
            .filter(|_| is_card)
            .map(|id| json!({ "id": id, "card": { "brand": "visa", "last4": "4242" } }))
            .collect();
        return (
            StatusCode::OK,
            json!({ "object": "list", "data": data, "has_more": false }).to_string(),
        )
            .into_response();
    }
    (StatusCode::OK, json!({}).to_string()).into_response()
}

/// `MonitorBillingHooks` must enforce the configured `ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`
/// (including limits below 10, above 10, and 0), and `MonitorBillingHooks` /
/// `TelemetryIngestionKeyBillingHooks` must reuse fresh positive PAYG verdicts without making a
/// duplicate live Stripe call after `PgBillingProjectAdmission::require_live` has already checked
/// admission (while still bypassing stale denials so newly added cards unblock immediately).
#[tokio::test]
async fn monitor_billing_hooks_honor_configured_free_plan_limit_and_reuse_live_payg_result(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    let stripe = CountingStripe::default();
    stripe.set_cards("cus_cap_payg", &["pm_live_1"]);
    let provider: Arc<dyn BillingProvider> = Arc::new(
        StripeBillingProvider::new("sk_test_cap_payg", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1),
    );
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let sub_plans = plans();

    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::clone(&provider)),
        cache: Some(Arc::clone(&cache)),
        semaphore: Arc::new(Semaphore::in_process()),
        plans: sub_plans.clone(),
        ..BillingHookRuntime::default()
    }));
    let env_12 = EnvSource::from_pairs([("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "12")]);
    let limits_12 = FreePlanLimits::from_env(&env_12, &mut Vec::new());
    let service = service_on(&pool, Arc::clone(&runtime), limits_12)?;
    let mon_table = find_table(MONITOR_TABLE).ok_or("Monitor table")?;
    let key_table = find_table(TELEMETRY_INGESTION_KEY_TABLE).ok_or("TelemetryIngestionKey")?;
    let root = InteractionProps::root();

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
               (_id, version, name, slug, "planName", "paymentProviderPlanId",
                "paymentProviderCustomerId", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Free Cap Project', $2, 'Free', 'plan_free_m', 'cus_cap_payg', 'active')"#,
    )
    .bind(project)
    .bind(format!("free-cap-{}", project.simple()))
    .execute(&pool)
    .await?;
    let up: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;

    // 1. Live admission check hits Stripe ONCE across the unified stack; Enterprise hooks
    //    never duplicate PAYG or limit queries (#21811).
    let billing_service = Arc::new(BillingService::new(
        BillingSettings {
            enabled: true,
            ..BillingSettings::default()
        },
        Some(Arc::clone(&provider)),
    ));
    let admission = PgBillingProjectAdmission::new(
        pool.clone(),
        true,
        sub_plans.clone(),
        Some(billing_service),
        Some(Arc::clone(&cache)),
        Arc::new(SystemClock) as Arc<dyn CacheClock>,
    );
    admission.require_live(&project.to_string()).await?;
    assert_eq!(stripe.take_payment_method_calls(), 1);

    for i in 1..=11 {
        create_monitor(&service, project, up, &format!("cap-mon-{i}")).await?;
    }
    // Create a TelemetryIngestionKey as well: still 0 duplicate Stripe calls!
    let mut key_row = PgRow::new();
    key_row.insert("projectId".into(), json!(project));
    key_row.insert("name".into(), json!("CapKey"));
    key_row.insert("secretKey".into(), json!(Uuid::new_v4()));
    key_row.insert("isEnabled".into(), json!(true));
    service
        .create(key_table, key_row, &root, Vec::new())
        .await?;
    assert_eq!(
        stripe.take_payment_method_calls(),
        0,
        "unified hooks must not duplicate live Stripe calls"
    );

    // Promote a Manual monitor to Website as monitor #12 -> allowed under limit 12;
    // adding #13 is refused with the configured limit of 12.
    let manual_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
               (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'Manual12', 'manual-12', 'Manual', $3)"#,
    )
    .bind(manual_id)
    .bind(project)
    .bind(up)
    .execute(&pool)
    .await?;
    assert_eq!(
        service
            .update_one_by_id(
                mon_table,
                manual_id,
                PgRow::from_iter([("monitorType".into(), json!("Website"))]),
                None,
                &root,
            )
            .await?,
        1
    );
    let over_12 = create_monitor(&service, project, up, "cap-mon-13").await;
    assert!(
        matches!(&over_12, Err(DbError::BadData(msg)) if msg.contains("limit of 12 active monitors")),
        "expected configured limit of 12 refusal, got {over_12:?}"
    );
    assert_eq!(stripe.take_payment_method_calls(), 0);

    // 2. Lower Free plan limit BELOW 10 (to 2) on a fresh project: 2 allowed, 3rd refused,
    //    and Manual -> Website promotion at cap 2 is refused.
    let env_2 = EnvSource::from_pairs([("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "2")]);
    let service_2 = service_on(
        &pool,
        Arc::clone(&runtime),
        FreePlanLimits::from_env(&env_2, &mut Vec::new()),
    )?;
    let project_low = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
               (_id, version, name, slug, "planName", "paymentProviderPlanId",
                "paymentProviderCustomerId", "paymentProviderHasPaymentMethod",
                "paymentProviderPaymentMethodReadAt", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Low Cap', $2, 'Free', 'plan_free_m', 'cus_cap_payg', true, NOW(), 'active')"#,
    )
    .bind(project_low)
    .bind(format!("low-cap-{}", project_low.simple()))
    .execute(&pool)
    .await?;
    let up_low: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
    )
    .bind(project_low)
    .fetch_one(&pool)
    .await?;
    create_monitor(&service_2, project_low, up_low, "low-1").await?;
    create_monitor(&service_2, project_low, up_low, "low-2").await?;
    let over_2 = create_monitor(&service_2, project_low, up_low, "low-3").await;
    assert!(
        matches!(&over_2, Err(DbError::BadData(msg)) if msg.contains("limit of 2 active monitors")),
        "expected configured limit of 2 refusal, got {over_2:?}"
    );
    let manual_low = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
               (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'ManualLow', 'manual-low', 'Manual', $3)"#,
    )
    .bind(manual_low)
    .bind(project_low)
    .bind(up_low)
    .execute(&pool)
    .await?;
    let promote_over_2 = service_2
        .update_one_by_id(
            mon_table,
            manual_low,
            PgRow::from_iter([("monitorType".into(), json!("Website"))]),
            None,
            &root,
        )
        .await;
    assert!(
        matches!(&promote_over_2, Err(DbError::BadData(msg)) if msg.contains("limit of 2 active monitors")),
        "expected configured limit of 2 refusal on update, got {promote_over_2:?}"
    );
    // Kept positive payment method on DB avoided Stripe calls even before cache warmed.
    assert_eq!(stripe.take_payment_method_calls(), 0);

    // 3. Stale denial in cache + kept DB false MUST still be bypassed (`allow_stale_denial = false`)
    //    so adding a card unblocks immediately, and removing all cards refuses with 402.
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderHasPaymentMethod" = false,
               "paymentProviderPaymentMethodReadAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(project_low)
    .execute(&pool)
    .await?;
    cache
        .set(
            &PgPayAsYouGoService::verdict_key(project_low),
            "none|0".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    create_monitor(&service, project_low, up_low, "unblocked-after-card").await?;
    assert_eq!(
        stripe.take_payment_method_calls(),
        1,
        "stale denial must bypass cache and check Stripe live once"
    );

    // 4. Limit of 0 allows no active monitors on Free plan.
    let env_0 = EnvSource::from_pairs([("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN", "0")]);
    let service_0 = service_on(
        &pool,
        Arc::clone(&runtime),
        FreePlanLimits::from_env(&env_0, &mut Vec::new()),
    )?;
    let project_zero = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
               (_id, version, name, slug, "planName", "paymentProviderPlanId",
                "paymentProviderCustomerId", "paymentProviderHasPaymentMethod",
                "paymentProviderPaymentMethodReadAt", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Zero Cap', $2, 'Free', 'plan_free_m', 'cus_cap_payg', true, NOW(), 'active')"#,
    )
    .bind(project_zero)
    .bind(format!("zero-cap-{}", project_zero.simple()))
    .execute(&pool)
    .await?;
    let up_zero: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
    )
    .bind(project_zero)
    .fetch_one(&pool)
    .await?;
    let over_0 = create_monitor(&service_0, project_zero, up_zero, "zero-1").await;
    assert!(
        matches!(&over_0, Err(DbError::BadData(msg)) if msg.contains("0 active monitors")),
        "expected configured limit of 0 refusal, got {over_0:?}"
    );

    // 5. Removing cards + stale denial returns 402 PaymentRequired.
    stripe.set_cards("cus_cap_payg", &[]);
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderHasPaymentMethod" = false,
               "paymentProviderPaymentMethodReadAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(project_low)
    .execute(&pool)
    .await?;
    forget_billing_answer(Some(cache.as_ref()), &project_low.to_string()).await;
    let no_card = create_monitor(&service, project_low, up_low, "denied-without-card").await;
    assert!(matches!(no_card, Err(DbError::PaymentRequired(_))));

    // 6. Fresh project with NULL kept payment-method columns hits Stripe live once on create,
    //    then reuses the kept/cached answer on a second create.
    stripe.set_cards("cus_cap_payg", &["pm_live_1"]);
    stripe.take_payment_method_calls();
    let project_null = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
               (_id, version, name, slug, "planName", "paymentProviderPlanId",
                "paymentProviderCustomerId", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Null Kept', $2, 'Free', 'plan_free_m', 'cus_cap_payg', 'active')"#,
    )
    .bind(project_null)
    .bind(format!("null-kept-{}", project_null.simple()))
    .execute(&pool)
    .await?;
    let up_null: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
    )
    .bind(project_null)
    .fetch_one(&pool)
    .await?;
    create_monitor(&service, project_null, up_null, "null-1").await?;
    assert_eq!(stripe.take_payment_method_calls(), 1);
    create_monitor(&service, project_null, up_null, "null-2").await?;
    assert_eq!(stripe.take_payment_method_calls(), 0);

    Ok(())
}

/// Regression for #21811:
/// 1. `ActiveMonitorLimit` runs as a `CreateLimit` inside the `INSERT` / `UPDATE`'s own
///    transaction, so creating and promoting active monitors works cleanly even on a
///    single-connection pool (`max_connections = 1`) where the old two-connection lock deadlocked.
/// 2. `register_billing_model_hooks` alone enqueues usage reports without performing duplicate
///    Stripe payment-method or plan-limit checks.
#[tokio::test]
async fn active_monitor_limit_runs_in_write_transaction_without_second_connection_or_ee_duplication(
) -> TestResult {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let single_conn_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(Duration::from_secs(3))
        .connect(db.url())
        .await?;

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
               (_id, version, name, slug, "planName", "paymentProviderPlanId",
                "paymentProviderCustomerId", "paymentProviderHasPaymentMethod",
                "paymentProviderPaymentMethodReadAt", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'OneConn', $2, 'Free', 'plan_free_m', 'cus_one_conn', true, NOW(), 'active')"#,
    )
    .bind(project)
    .bind(format!("one-conn-{}", project.simple()))
    .execute(&pool)
    .await?;
    let up: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, priority, "isOperationalState")
           VALUES (1, $1, 'Operational', 'operational', '#00ff00', 1, true) RETURNING _id"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;

    // 1. Unified hook stack on a 1-connection pool: create + Manual->Website promote succeed
    //    without deadlocking, and exceeding the limit of 2 is still refused cleanly.
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans(),
        ..BillingHookRuntime::default()
    }));
    let limits_2 = FreePlanLimits {
        active_monitors: 2,
        ..FreePlanLimits::default()
    };
    let single_service = service_on(&single_conn_pool, Arc::clone(&runtime), limits_2)?;
    create_monitor(&single_service, project, up, "one-conn-1").await?;

    let manual_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor"
               (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
           VALUES ($1, 1, $2, 'OneConnManual', 'one-conn-manual', 'Manual', $3)"#,
    )
    .bind(manual_id)
    .bind(project)
    .bind(up)
    .execute(&pool)
    .await?;
    let mon_table = find_table(MONITOR_TABLE).ok_or("Monitor")?;
    let root = InteractionProps::root();
    assert_eq!(
        single_service
            .update_one_by_id(
                mon_table,
                manual_id,
                PgRow::from_iter([("monitorType".into(), json!("Website"))]),
                None,
                &root,
            )
            .await?,
        1
    );
    let third = create_monitor(&single_service, project, up, "one-conn-3").await;
    assert!(
        matches!(&third, Err(DbError::BadData(msg)) if msg.contains("limit of 2 active monitors")),
        "{third:?}"
    );

    // 2. Enterprise hooks registered alone make zero Stripe calls and enforce no duplicate
    //    plan limit while still queueing `ActiveMonitoring:ReportUsage`.
    let stripe = CountingStripe::default();
    let provider: Arc<dyn BillingProvider> = Arc::new(
        StripeBillingProvider::new("sk_test_ee_only", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1),
    );
    let ee_only_runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(provider),
        semaphore: Arc::new(Semaphore::in_process()),
        plans: plans(),
        ..BillingHookRuntime::default()
    }));
    let mut ee_hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut ee_hooks, ee_only_runtime)?;
    let ee_only_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: ee_hooks,
            ..PgServiceConfig::default()
        },
    );
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    create_monitor(&ee_only_svc, project, up, "ee-only-usage-report").await?;
    assert_eq!(
        stripe.take_payment_method_calls(),
        0,
        "MonitorBillingHooks must not make duplicate Stripe PAYG calls"
    );
    let queued: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(ACTIVE_MONITOR_USAGE_REPORT_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(queued, 1);
    Ok(())
}
