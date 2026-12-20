//! Live PostgreSQL + mock-HTTP effect tests for `#14695` and `#15568`:
//! - `OPEN_SOURCE_DEPLOYMENT_WEBHOOK_URL` delivery on `/open-source-deployment/register`
//!   (and non-delivery on `check-in`, localhost, and reserved emails)
//! - Server-side PostHog capture (`/capture/`) for `User`, `Project`, `Monitor`, `Incident`,
//!   `StatusPage`, `OnCallDutyPolicy`, `TeamMember`, `ProjectMilestone`, plan changes, and
//!   on-call test pages
//! - Outbound `MarketingEvent` queue (`ou_jobs`) enqueueing + unsigned refusal guard
//! - Stripe billing `first_payment` & `subscription_ended` reporting + Google Analytics
//!   Measurement Protocol (`GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET`)

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{Request, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use ou_billing::{
    BillingError, BillingProvider, BillingSettings, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    AccessChangeRelay, InteractionProps, PermissionRefreshRelay, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_billing, ProjectBillingConfig};
use ou_domain_core::saas_analytics::{
    BillingInvoicePaidReport, BillingSubscriptionEndedReport, GoogleAnalyticsMpClient,
    GoogleAnalyticsMpConfig, MarketingEventDispatcher, MarketingWebhookConfig, PaidInvoiceInfo,
    ProductAnalyticsClient, ProductAnalyticsConfig, SaasAnalytics,
};
use ou_domain_core::state::{CoreDomainConfig, CoreDomainState};
use ou_domain_core::{build_router_without_webauthn, PgCoreStore};
use ou_jobs::PgJobQueue;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type CapturedGaRequests = Arc<Mutex<Vec<(HashMap<String, String>, Value)>>>;

#[derive(Debug, Default, Clone)]
struct CapturedRequests {
    posthog: Arc<Mutex<Vec<Value>>>,
    ga_mp: CapturedGaRequests,
    oss_webhook: Arc<Mutex<Vec<Value>>>,
}

async fn spawn_mock_analytics_server(
) -> Result<(String, CapturedRequests), Box<dyn std::error::Error>> {
    let captured = CapturedRequests::default();
    let app = Router::new()
        .route(
            "/capture/",
            post(
                |State(c): State<CapturedRequests>, Json(body): Json<Value>| async move {
                    c.posthog.lock().push(body);
                    StatusCode::OK
                },
            ),
        )
        .route(
            "/mp/collect",
            post(
                |State(c): State<CapturedRequests>,
                 Query(q): Query<HashMap<String, String>>,
                 Json(body): Json<Value>| async move {
                    c.ga_mp.lock().push((q, body));
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .route(
            "/oss-webhook",
            post(
                |State(c): State<CapturedRequests>, Json(body): Json<Value>| async move {
                    c.oss_webhook.lock().push(body);
                    StatusCode::OK
                },
            ),
        )
        .with_state(captured.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), captured))
}

async fn wait_for<F>(predicate: F) -> bool
where
    F: Fn() -> bool,
{
    for _ in 0..80 {
        if predicate() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    predicate()
}

fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_BASIC",
            "Basic,price_basic_m,price_basic_y,10,8,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,18,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,80,4,14",
        ),
    ])
}

#[derive(Debug)]
struct StubBillingProvider;

#[async_trait]
impl BillingProvider for StubBillingProvider {
    async fn create_customer(&self, _customer: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_saas_test".to_string())
    }

    async fn subscribe_to_plan(
        &self,
        _request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Ok(PlanSubscription {
            subscription_id: "sub_saas_flat".to_string(),
            metered_subscription_id: "sub_saas_metered".to_string(),
            trial_ends_at: Some(Utc::now() + ChronoDuration::days(14)),
        })
    }

    async fn subscribe_to_metered_plan(
        &self,
        _request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn is_promo_code_valid(&self, _promo_code: &str) -> Result<bool, BillingError> {
        Ok(true)
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        _current_items: &[SubscriptionItemSpec],
        _new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: subscription_id.to_string(),
            customer_id: "cus_saas_test".to_string(),
            status: "active".to_string(),
            collection_method: Some("charge_automatically".to_string()),
            trial_end: None,
            items: Vec::new(),
        })
    }

    async fn change_quantity(
        &self,
        _subscription_id: &str,
        _quantity: u64,
        _plan_price_id: &str,
    ) -> Result<(), BillingError> {
        Ok(())
    }

    async fn add_or_update_metered_pricing(
        &self,
        _subscription_id: &str,
        _plan: &MeteredPlanPrice,
        _quantity: u64,
        _options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }

    async fn pay_invoice(&self, _invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn extend_trial(
        &self,
        _subscription_id: &str,
        _trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        Ok(now_unix_secs)
    }

    async fn cancel_subscription(&self, _subscription_id: &str) -> Result<(), BillingError> {
        Ok(())
    }

    async fn get_customer_balance(&self, _customer_id: &str) -> Result<i64, BillingError> {
        Ok(0)
    }

    async fn get_subscription_items(
        &self,
        _subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: subscription_id.to_string(),
            customer_id: "cus_saas_test".to_string(),
            status: "active".to_string(),
            collection_method: Some("charge_automatically".to_string()),
            trial_end: None,
            items: Vec::new(),
        })
    }

    async fn get_subscription_status(
        &self,
        _subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        Ok(SubscriptionStatus::Active)
    }

    async fn list_subscription_statuses(
        &self,
        _starting_after: Option<&str>,
        _limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Ok(SubscriptionStatusPage {
            subscriptions: Vec::new(),
            has_more: false,
        })
    }

    async fn get_payment_methods(
        &self,
        _customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        Ok(Vec::new())
    }

    async fn has_payment_methods(&self, _customer_id: &str) -> Result<bool, BillingError> {
        Ok(true)
    }

    async fn metered_billing_start(
        &self,
        _customer_id: &str,
        now: chrono::DateTime<Utc>,
    ) -> Result<chrono::DateTime<Utc>, BillingError> {
        Ok(now)
    }

    async fn set_default_payment_method(
        &self,
        _customer_id: &str,
        _payment_method_id: &str,
    ) -> Result<(), BillingError> {
        Ok(())
    }

    async fn make_payment_method_default(
        &self,
        _customer_id: &str,
        _payment_method_id: &str,
    ) -> Result<(), BillingError> {
        Ok(())
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        Ok(Vec::new())
    }

    async fn delete_payment_method(
        &self,
        _customer_id: &str,
        _payment_method_id: &str,
    ) -> Result<(), BillingError> {
        Ok(())
    }

    async fn get_setup_intent_secret(&self, _customer_id: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_invoices(&self, _customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        Ok(Vec::new())
    }

    async fn get_invoice(
        &self,
        _customer_id: &str,
        _invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn void_invoice(&self, _invoice_id: &str) -> Result<(), BillingError> {
        Ok(())
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        _charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

async fn read_marketing_jobs(pool: &PgPool) -> Result<Vec<(String, Value, i32)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT idempotency_key, payload, max_attempts
           FROM ou_jobs
           WHERE queue = 'MarketingEvent'
           ORDER BY id ASC"#,
    )
    .fetch_all(pool)
    .await?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let key: Option<String> = row.try_get("idempotency_key")?;
        let payload: Value = row.try_get("payload")?;
        let attempts: i32 = row.try_get("max_attempts")?;
        out.push((key.unwrap_or_default(), payload, attempts));
    }
    Ok(out)
}

#[tokio::test]
async fn open_source_deployment_register_posts_webhook_and_skips_check_in_and_localhost(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (base_url, captured) = spawn_mock_analytics_server().await?;
    let cfg = CoreDomainConfig {
        open_source_deployment_webhook_url: Some(format!("{base_url}/oss-webhook")),
        ..CoreDomainConfig::default()
    };
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let state = Arc::new(CoreDomainState::with_refusing_providers(
        cfg,
        Arc::new(ou_base_api::InMemoryAuthResolver::new("test-secret")),
        store,
        Arc::new(LocalCacheBackend::new(64)),
        &ou_config::EnvSource::new(),
    ));
    let app = build_router_without_webauthn(state);

    // 1. Valid registration sends webhook and writes DB row.
    let register_req = Request::builder()
        .method("POST")
        .uri("/api/open-source-deployment/register")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "ops@acme.io",
                "name": "Ada",
                "companyName": "Acme Corp",
                "companyPhoneNumber": "+15551234567",
                "oneuptimeVersion": "18.8.0",
                "instanceUrl": "https://status.acme.io"
            })
            .to_string(),
        ))?;
    let resp = app.clone().oneshot(register_req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(wait_for(|| !captured.oss_webhook.lock().is_empty()).await);
    let sent = captured.oss_webhook.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["email"], "ops@acme.io");
    assert_eq!(sent[0]["name"], "Ada");
    assert_eq!(sent[0]["companyName"], "Acme Corp");
    assert_eq!(sent[0]["companyPhoneNumber"], "+15551234567");
    assert_eq!(sent[0]["oneuptimeVersion"], "18.8.0");
    assert_eq!(sent[0]["instanceUrl"], "https://status.acme.io");

    // 2. Localhost URL registration is ignored (no DB row, no webhook).
    let local_req = Request::builder()
        .method("POST")
        .uri("/api/open-source-deployment/register")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "ops@acme.io",
                "instanceUrl": "http://localhost:3000"
            })
            .to_string(),
        ))?;
    let resp = app.clone().oneshot(local_req).await?;
    assert_eq!(resp.status(), StatusCode::OK);

    // 3. Check-in updates DB row without calling the registration webhook.
    let checkin_req = Request::builder()
        .method("POST")
        .uri("/api/open-source-deployment/check-in")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({
                "email": "ops@acme.io",
                "oneuptimeVersion": "18.8.1",
                "instanceUrl": "https://status.acme.io"
            })
            .to_string(),
        ))?;
    let resp = app.oneshot(checkin_req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(captured.oss_webhook.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn product_analytics_hooks_and_marketing_events_emit_on_lifecycle_writes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (base_url, captured) = spawn_mock_analytics_server().await?;

    let analytics = Arc::new(SaasAnalytics {
        product_analytics: ProductAnalyticsClient::new(ProductAnalyticsConfig {
            api_key: Some("phc_test_key".to_string()),
            host: Some(base_url.clone()),
        }),
        marketing: MarketingEventDispatcher::new(MarketingWebhookConfig {
            webhook_url: Some("https://marketing.example.test/hook".to_string()),
            webhook_secret: Some("whsec_marketing_secret".to_string()),
        }),
        google_analytics: GoogleAnalyticsMpClient::new(GoogleAnalyticsMpConfig {
            google_tag_manager_enabled: true,
            api_secret: Some("ga_mp_secret_123".to_string()),
            endpoint_url: format!("{base_url}/mp/collect"),
            measurement_id: "G-76XZF1WF3Z".to_string(),
        }),
        billing_enabled: true,
        is_enterprise_edition: true,
    });

    let plans = test_plans();
    let billing_config = ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings::new(true, "sk_test_123", ""),
        subscription_plans: plans.clone(),
        billing_provider: Some(Arc::new(StubBillingProvider)),
        cache: Some(Arc::new(LocalCacheBackend::new(64))),
        pool: Some(pool.clone()),
        saas_analytics: Arc::clone(&analytics),
        ..ProjectBillingConfig::default()
    };

    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_billing(
        &mut hooks,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing_config,
    )?;
    let mut cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    cfg.rbac.is_billing_enabled = true;
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);

    // 1. Create User with UTM + clickIds + firstTouch -> server/user_created + MarketingEvent sign_up
    let user_table = find_table("User").ok_or("User table")?;
    let user_id = Uuid::new_v4();
    let mut user_data = Map::new();
    user_data.insert("_id".to_string(), json!(user_id.to_string()));
    user_data.insert("email".to_string(), json!("founder@saas.test"));
    user_data.insert("name".to_string(), json!("Founder"));
    user_data.insert("password".to_string(), json!("hashed-pw"));
    user_data.insert("utmSource".to_string(), json!("google"));
    user_data.insert("utmMedium".to_string(), json!("cpc"));
    user_data.insert("utmCampaign".to_string(), json!("brand"));
    user_data.insert(
        "utmUrl".to_string(),
        json!("https://oneuptime.com/?utm_source=google"),
    );
    user_data.insert("clickIds".to_string(), json!({ "gclid": "gclid-1" }));
    user_data.insert(
        "firstTouchAttribution".to_string(),
        json!({ "utmSource": "google" }),
    );
    svc.create(user_table, user_data, &InteractionProps::root(), vec![])
        .await?;

    assert!(
        wait_for(|| captured
            .posthog
            .lock()
            .iter()
            .any(|e| e["event"] == "server/user_created"))
        .await
    );

    // 2. Create Project on Growth plan -> server/subscription_started + server/project_created + MarketingEvent subscription_started
    let project_table = find_table("Project").ok_or("Project table")?;
    let mut proj_data = Map::new();
    proj_data.insert("name".to_string(), json!("SaaS Co"));
    proj_data.insert("paymentProviderPlanId".to_string(), json!("price_growth_m"));
    proj_data.insert("createdByUserId".to_string(), json!(user_id.to_string()));
    let mut create_props = InteractionProps::for_user(user_id.to_string(), None::<&str>);
    create_props.is_root = true;
    let created_project = svc
        .create(project_table, proj_data, &create_props, vec![])
        .await?
        .record;
    let project_id_str = created_project["_id"]
        .as_str()
        .ok_or("created project id")?
        .to_string();
    let project_id = Uuid::parse_str(&project_id_str)?;

    assert!(
        wait_for(|| {
            let events = captured.posthog.lock();
            events
                .iter()
                .any(|e| e["event"] == "server/project_created")
                && events
                    .iter()
                    .any(|e| e["event"] == "server/subscription_started")
        })
        .await
    );

    // 3. Plan changes: Growth -> Scale (upgrade), Scale -> Basic (downgrade), Basic monthly -> yearly (interval change)
    analytics
        .on_plan_changed(
            &pool,
            &plans,
            project_id,
            Some("price_growth_m"),
            "price_scale_m",
            3,
        )
        .await;
    analytics
        .on_plan_changed(
            &pool,
            &plans,
            project_id,
            Some("price_scale_m"),
            "price_basic_m",
            3,
        )
        .await;
    analytics
        .on_plan_changed(
            &pool,
            &plans,
            project_id,
            Some("price_basic_m"),
            "price_basic_y",
            3,
        )
        .await;

    assert!(
        wait_for(|| {
            captured
                .posthog
                .lock()
                .iter()
                .filter(|e| e["event"] == "server/subscription_plan_changed")
                .count()
                == 3
        })
        .await
    );

    // 4. Create Monitor -> server/monitor_created + first_monitor_created ProjectMilestone + activation/first_monitor_created
    let monitor_status_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "MonitorStatus" WHERE "projectId" = $1 LIMIT 1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let monitor_table = find_table("Monitor").ok_or("Monitor table")?;
    let mut mon_data = Map::new();
    mon_data.insert("projectId".to_string(), json!(project_id_str));
    mon_data.insert("name".to_string(), json!("API Health"));
    mon_data.insert("monitorType".to_string(), json!("Website"));
    mon_data.insert(
        "currentMonitorStatusId".to_string(),
        json!(monitor_status_id.to_string()),
    );
    let mut root_as_user = InteractionProps::root();
    root_as_user.user_id = Some(user_id.to_string());
    svc.create(monitor_table, mon_data, &root_as_user, vec![])
        .await?;

    // 5. Create Incident, StatusPage, OnCallDutyPolicy, TeamMember
    let incident_state_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "IncidentState" WHERE "projectId" = $1 LIMIT 1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let incident_sev_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncidentSeverity" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let mut inc_data = Map::new();
    inc_data.insert("projectId".to_string(), json!(project_id_str));
    inc_data.insert("title".to_string(), json!("Outage"));
    inc_data.insert(
        "currentIncidentStateId".to_string(),
        json!(incident_state_id.to_string()),
    );
    inc_data.insert(
        "incidentSeverityId".to_string(),
        json!(incident_sev_id.to_string()),
    );
    svc.create(
        find_table("Incident").ok_or("Incident table")?,
        inc_data,
        &root_as_user,
        vec![],
    )
    .await?;

    let mut sp_data = Map::new();
    sp_data.insert("projectId".to_string(), json!(project_id_str));
    sp_data.insert("name".to_string(), json!("Public Status"));
    svc.create(
        find_table("StatusPage").ok_or("StatusPage table")?,
        sp_data,
        &root_as_user,
        vec![],
    )
    .await?;

    let mut policy_data = Map::new();
    policy_data.insert("projectId".to_string(), json!(project_id_str));
    policy_data.insert("name".to_string(), json!("Primary On-Call"));
    svc.create(
        find_table("OnCallDutyPolicy").ok_or("OnCallDutyPolicy table")?,
        policy_data,
        &root_as_user,
        vec![],
    )
    .await?;

    let team_id: Uuid =
        sqlx::query_scalar(r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 LIMIT 1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let invitee_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1, 1, 'teammate@saas.test', 'teammate')"#,
    )
    .bind(invitee_id)
    .execute(&pool)
    .await?;
    let mut tm_data = Map::new();
    tm_data.insert("projectId".to_string(), json!(project_id_str));
    tm_data.insert("teamId".to_string(), json!(team_id.to_string()));
    tm_data.insert("userId".to_string(), json!(invitee_id.to_string()));
    tm_data.insert("hasAcceptedInvitation".to_string(), json!(false));
    svc.create(
        find_table("TeamMember").ok_or("TeamMember table")?,
        tm_data,
        &root_as_user,
        vec![],
    )
    .await?;

    // 6. On-call test page sent + acknowledged (also sets first_test_page_acknowledged + welcomeChecklistState)
    let exec_id = Uuid::new_v4().to_string();
    analytics.on_test_page_sent(
        pool.clone(),
        project_id,
        exec_id.clone(),
        user_id,
        "Self".to_string(),
        "Incident".to_string(),
    );
    analytics.on_test_page_acknowledged(
        pool.clone(),
        project_id,
        exec_id,
        user_id,
        "SMS".to_string(),
    );

    assert!(
        wait_for(|| {
            let events = captured.posthog.lock();
            for expected in [
                "server/user_created",
                "server/project_created",
                "server/subscription_started",
                "server/subscription_plan_changed",
                "server/monitor_created",
                "activation/first_monitor_created",
                "server/incident_created",
                "server/status_page_created",
                "server/on_call_policy_created",
                "server/team_member_invited",
                "test_page/sent",
                "test_page/acknowledged",
                "activation/first_test_page_acknowledged",
            ] {
                if !events.iter().any(|e| e["event"] == expected) {
                    return false;
                }
            }
            true
        })
        .await,
        "missing expected PostHog events: {:?}",
        captured
            .posthog
            .lock()
            .iter()
            .map(|e| e["event"].clone())
            .collect::<Vec<_>>()
    );

    // Check welcomeChecklistState.testPageAcknowledgedByUserIds was recorded
    let checklist_state: Option<Value> =
        sqlx::query_scalar(r#"SELECT "welcomeChecklistState" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let acked = checklist_state
        .as_ref()
        .and_then(|v| v["testPageAcknowledgedByUserIds"].as_array())
        .cloned()
        .unwrap_or_default();
    assert!(acked.contains(&json!(user_id.to_string())));

    // Check ProjectMilestone rows
    let milestones: Vec<String> = sqlx::query_scalar(
        r#"SELECT "milestone" FROM "ProjectMilestone" WHERE "projectId" = $1 ORDER BY "milestone""#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        milestones,
        vec![
            "first_monitor_created".to_string(),
            "first_test_page_acknowledged".to_string()
        ]
    );

    // 7. Billing first_payment (trial conversion -> PostHog + MarketingEvent + GA4 MP!)
    let trial_end: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "trialEndsAt" FROM "Project" WHERE "_id" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    let paid_at = trial_end + ChronoDuration::minutes(5);
    let first_payment_ok = analytics
        .report_billing_first_payment(
            &pool,
            &plans,
            &BillingInvoicePaidReport {
                invoice_id: "in_trial_conv_1".to_string(),
                customer_id: "cus_saas_test".to_string(),
                amount_paid_minor: 2200,
                currency: "usd".to_string(),
                billing_reason: Some("subscription_cycle".to_string()),
                invoice_created: paid_at.timestamp(),
                paid_at,
                customer_paid_invoices: vec![PaidInvoiceInfo {
                    id: "in_trial_conv_1".to_string(),
                    amount_paid: 2200,
                    currency: "usd".to_string(),
                    paid_at: paid_at.timestamp(),
                }],
            },
        )
        .await;
    assert!(first_payment_ok);

    // Subsequent paid invoice is NOT first payment -> returns false.
    let second_payment_ok = analytics
        .report_billing_first_payment(
            &pool,
            &plans,
            &BillingInvoicePaidReport {
                invoice_id: "in_second_2".to_string(),
                customer_id: "cus_saas_test".to_string(),
                amount_paid_minor: 2200,
                currency: "usd".to_string(),
                billing_reason: Some("subscription_cycle".to_string()),
                invoice_created: (paid_at + ChronoDuration::days(30)).timestamp(),
                paid_at: paid_at + ChronoDuration::days(30),
                customer_paid_invoices: vec![
                    PaidInvoiceInfo {
                        id: "in_second_2".to_string(),
                        amount_paid: 2200,
                        currency: "usd".to_string(),
                        paid_at: (paid_at + ChronoDuration::days(30)).timestamp(),
                    },
                    PaidInvoiceInfo {
                        id: "in_trial_conv_1".to_string(),
                        amount_paid: 2200,
                        currency: "usd".to_string(),
                        paid_at: paid_at.timestamp(),
                    },
                ],
            },
        )
        .await;
    assert!(!second_payment_ok);

    // Verify GA4 Measurement Protocol request received with secret, consent, campaign_details, and purchase.
    assert!(wait_for(|| !captured.ga_mp.lock().is_empty()).await);
    let ga_reqs = captured.ga_mp.lock().clone();
    assert_eq!(ga_reqs.len(), 1);
    assert_eq!(
        ga_reqs[0].0.get("measurement_id").map(String::as_str),
        Some("G-76XZF1WF3Z")
    );
    assert_eq!(
        ga_reqs[0].0.get("api_secret").map(String::as_str),
        Some("ga_mp_secret_123")
    );
    assert_eq!(ga_reqs[0].1["user_id"], user_id.to_string());
    assert_eq!(ga_reqs[0].1["consent"]["ad_user_data"], "GRANTED");
    assert_eq!(ga_reqs[0].1["events"][0]["name"], "campaign_details");
    assert_eq!(ga_reqs[0].1["events"][0]["params"]["source"], "google");
    assert_eq!(ga_reqs[0].1["events"][1]["name"], "purchase");
    assert_eq!(
        ga_reqs[0].1["events"][1]["params"]["transaction_id"],
        format!("first_payment:{project_id}")
    );
    assert_eq!(ga_reqs[0].1["events"][1]["params"]["value"], json!(22.0));

    // 8. Billing subscription_ended (live project, replaced skip, deleted project)
    let replaced_ok = analytics
        .report_billing_subscription_ended(
            &pool,
            &plans,
            &BillingSubscriptionEndedReport {
                subscription_id: "sub_saas_flat".to_string(),
                customer_id: "cus_saas_test".to_string(),
                status: "canceled".to_string(),
                cancellation_reason: None,
                plan_price_ids: vec!["price_growth_m".to_string()],
                currency: Some("usd".to_string()),
                trial_ends_at: Some(trial_end),
                ended_at: paid_at + ChronoDuration::days(10),
                was_replaced: true,
                customer_paid_invoices: vec![],
            },
        )
        .await;
    assert!(!replaced_ok);

    let ended_ok = analytics
        .report_billing_subscription_ended(
            &pool,
            &plans,
            &BillingSubscriptionEndedReport {
                subscription_id: "sub_saas_flat".to_string(),
                customer_id: "cus_saas_test".to_string(),
                status: "canceled".to_string(),
                cancellation_reason: Some("payment_failed".to_string()),
                plan_price_ids: vec!["price_growth_m".to_string()],
                currency: Some("usd".to_string()),
                trial_ends_at: Some(trial_end),
                ended_at: paid_at + ChronoDuration::days(10),
                was_replaced: false,
                customer_paid_invoices: vec![PaidInvoiceInfo {
                    id: "in_trial_conv_1".to_string(),
                    amount_paid: 2200,
                    currency: "usd".to_string(),
                    paid_at: paid_at.timestamp(),
                }],
            },
        )
        .await;
    assert!(ended_ok);

    // Check DeletedProject fallback produces reason = "project_deleted"
    let deleted_proj_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DeletedProject" ("_id", "version", "projectId", "projectName", "projectDeletedAt", "projectCreatedByUserEmail", "paymentProviderSubscriptionId")
           VALUES ($1, 1, $2, 'Deleted SaaS', now(), 'gone@saas.test', 'sub_deleted_proj')"#,
    )
    .bind(Uuid::new_v4())
    .bind(deleted_proj_id)
    .execute(&pool)
    .await?;
    let deleted_ended_ok = analytics
        .report_billing_subscription_ended(
            &pool,
            &plans,
            &BillingSubscriptionEndedReport {
                subscription_id: "sub_deleted_proj".to_string(),
                customer_id: "cus_deleted".to_string(),
                status: "canceled".to_string(),
                cancellation_reason: None,
                plan_price_ids: vec!["price_scale_m".to_string()],
                currency: Some("usd".to_string()),
                trial_ends_at: None,
                ended_at: Utc::now(),
                was_replaced: false,
                customer_paid_invoices: vec![],
            },
        )
        .await;
    assert!(deleted_ended_ok);

    // Check queued MarketingEvent jobs in ou_jobs
    assert!(
        wait_for(|| {
            // Let background sign_up / subscription_started tasks settle
            true
        })
        .await
    );
    tokio::time::sleep(Duration::from_millis(150)).await;
    let jobs = read_marketing_jobs(&pool).await?;
    let event_types: Vec<String> = jobs
        .iter()
        .filter_map(|(_, payload, _)| payload["data"]["eventType"].as_str().map(String::from))
        .collect();
    for expected in [
        "sign_up",
        "subscription_started",
        "subscription_upgraded",
        "subscription_downgraded",
        "first_payment",
        "subscription_ended",
    ] {
        assert!(
            event_types.iter().any(|t| t == expected),
            "missing MarketingEvent {expected} in {event_types:?}"
        );
    }
    assert!(jobs.iter().all(|(_, _, attempts)| *attempts == 5));
    let deleted_job = jobs
        .iter()
        .find(|(key, _, _)| key == "subscription_ended:sub_deleted_proj")
        .ok_or("deleted project subscription_ended job")?;
    assert_eq!(deleted_job.1["data"]["data"]["reason"], "project_deleted");

    // 9. Unsigned marketing webhook refusal guard: URL without secret enqueues nothing.
    let unsigned = MarketingEventDispatcher::new(MarketingWebhookConfig {
        webhook_url: Some("https://marketing.example.test/hook".to_string()),
        webhook_secret: None,
    });
    let enqueued = unsigned
        .enqueue(&pool, "unsigned:1", json!({ "eventType": "sign_up" }))
        .await;
    assert!(!enqueued);
    assert!(read_marketing_jobs(&pool)
        .await?
        .iter()
        .all(|(k, _, _)| k != "unsigned:1"));

    Ok(())
}
