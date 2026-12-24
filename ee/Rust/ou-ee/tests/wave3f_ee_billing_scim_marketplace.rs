//! Wave 3F integration & coverage tests for:
//! - `#14483` & `#14484`: Stripe calls (`change_plan_full`, `extend_trial_to_date`,
//!   `update_customer_business_details`, `create_coupon`, seat preservation, 404 cancel),
//!   telemetry metering/waiver/spend alerts, active monitor counts excluding Manual + PAYG 0,
//!   trial extension, plan change atomic + downgrade notice + Slack webhook, reactivation,
//!   repair missing customer, AI balance recharge, reseller plan action route, billing hooks
//!   (`Project`, `Monitor`, `StatusPage`, `StatusPageSubscriber`, `TelemetryIngestionKey`).
//! - `#14489`: SCIM verified user + password + default notification rules + repair,
//!   leave clean-up, PATCH/PUT attribute updates + account policy, `getAccountEmail`,
//!   guarded default-team removal + `shouldHaveAtLeastOneMember`, 409 uniqueness, seat &
//!   license limits, hosted `InviteMember` email, `ENCRYPTION_SECRET_PREVIOUS` rehash-on-use,
//!   Status Page SCIM password/welcome/PATCH/hard-delete, pagination/meta/Location/JSON token.
//! - `#14486`: Marketplace & Vercel project creation seeding full project defaults.

#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::Identities;
use ou_auth::crypto_tokens::{JsonWebToken, ResellerClaims, TokenSigningKey, UserSessionClaims};
use ou_auth::session_length::{SessionLengthRule, SessionLengths};
use ou_billing::{
    BillingProvider, BillingSettings, ChangePlanRequest, CustomerBusinessDetails,
    ExtendTrialRequest, ProductType, ResellerCouponRequest, SubscriptionItemSpec, SubscriptionPlan,
    SubscriptionPlans,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::LocalCacheBackend;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_ee::billing::{
    build_pg_billing_router, calculate_telemetry_usage_cost_usd, evaluate_telemetry_spend_alert,
    BillingMailer, BillingService, EnterpriseBillingProvider, NotificationRechargeRequest,
    PgBillingApiState, PgBillingStore, PgNotificationRechargeService, PgPayAsYouGoService,
    StripeBillingProvider, StripeWebhookEvent, TelemetrySpendRow,
};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell, ProjectBillingHooks,
    StatusPageBillingHooks, StatusPageSubscriberBillingHooks, TelemetryIngestionKeyBillingHooks,
    MONITOR_TABLE, PROJECT_TABLE, STATUS_PAGE_SUBSCRIBER_TABLE, STATUS_PAGE_TABLE,
    TELEMETRY_INGESTION_KEY_TABLE,
};
use ou_ee::cloud_marketplace_adapters::MarketplacePurchaseFacts;
use ou_ee::license::{
    compute_ed25519_jwk_thumbprint, issue_license_token, InMemoryLicenseInputsLoader,
    LicenseInputs, LicenseProvider, LicenseTokenClaims, TrustedLicenseKeyRing,
    LICENSE_TOKEN_AUDIENCE, LICENSE_TOKEN_ISSUER,
};
use ou_ee::marketplace::CloudMarketplaceKind;
use ou_ee::pg_governance::PgAuditLogRecorder;
use ou_ee::pg_marketplace::{LinkTarget, PgMarketplaceStore, PurchaseLink};
use ou_ee::pg_scim::PROJECT_SCIM_TABLE;
use ou_ee::scim::{
    build_pg_scim_identity_router, hash_scim_bearer_token, PgScimApiState, PgScimStore,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::AssertSqlSafe;
use std::sync::Arc;
use std::time::Duration;
use stripe::{list, refusal, reply, MockStripe};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[path = "support/scim.rs"]
mod scim_service;

/// The SCIM store over `pool`, writing teams and memberships through the hooks the app registers.
fn scim_store(
    pool: &sqlx::PgPool,
    is_billing_enabled: bool,
) -> Result<PgScimStore, Box<dyn std::error::Error>> {
    let service = scim_service::service(pool, is_billing_enabled, Arc::default())?;
    Ok(PgScimStore::new(pool.clone(), service, is_billing_enabled))
}

#[derive(Debug, Clone)]
struct RecordedEmail {
    to: String,
    template: String,
}

#[derive(Debug, Default)]
struct RecordingMailer {
    sent: Mutex<Vec<RecordedEmail>>,
}

impl RecordingMailer {
    fn sent(&self) -> Vec<RecordedEmail> {
        self.sent.lock().clone()
    }
}

#[async_trait]
impl BillingMailer for RecordingMailer {
    async fn send_template(
        &self,
        recipient: &str,
        _subject: &str,
        template: &str,
        _vars: Map<String, Value>,
        _project_id: Option<Uuid>,
    ) -> Result<(), String> {
        self.sent.lock().push(RecordedEmail {
            to: recipient.to_string(),
            template: template.to_string(),
        });
        Ok(())
    }
}

fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,plan_free_m,plan_free_y,0,0,0,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,plan_growth_m,plan_growth_y,22,20,1,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,plan_scale_m,plan_scale_y,99,89,2,14",
        ),
    ])
}

fn make_license_provider(
    user_limit: Option<u64>,
) -> Result<Arc<LicenseProvider>, Box<dyn std::error::Error>> {
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&aws_lc_rs::rand::SystemRandom::new())
        .map_err(|_| "pkcs8 failed")?;
    let kp = Ed25519KeyPair::from_pkcs8_maybe_unchecked(pkcs8.as_ref()).map_err(|_| "kp failed")?;
    let mut spki = vec![
        0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x03, 0x21, 0x00,
    ];
    spki.extend_from_slice(kp.public_key().as_ref());
    let pub_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        BASE64_STD.encode(&spki)
    );
    let raw_pub: [u8; 32] = kp.public_key().as_ref().try_into()?;
    let kid = compute_ed25519_jwk_thumbprint(&raw_pub);
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(&kid, &pub_pem)?;

    let now = Utc::now();
    let (_, tok) = issue_license_token(
        &kp,
        LicenseTokenClaims {
            iss: LICENSE_TOKEN_ISSUER.to_string(),
            aud: LICENSE_TOKEN_AUDIENCE.to_string(),
            sub: "scim-lic-3f".to_string(),
            license_key: "scim-key-3f".to_string(),
            company_name: "ScimCo".to_string(),
            user_limit,
            is_evaluation: false,
            features: vec!["*".to_string()],
            exp: (now + ChronoDuration::days(30)).timestamp(),
            iat: Some(now.timestamp()),
            instance_id: None,
            environment: None,
            can_be_white_labelled: Some(true),
        },
    )?;
    Ok(Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            db_token: Some(tok),
            ..LicenseInputs::default()
        })),
        ring,
    )))
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, axum::http::HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let bytes = match body {
        Some(v) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            serde_json::to_vec(&v)?
        }
        None => Vec::new(),
    };
    let resp = app
        .clone()
        .oneshot(builder.body(Body::from(bytes))?)
        .await?;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let raw = resp.into_body().collect().await?.to_bytes();
    let parsed = if raw.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&raw)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&raw).into_owned()))
    };
    Ok((status, hdrs, parsed))
}

#[tokio::test]
async fn wave3f_stripe_calls_and_billing_provider() -> TestResult {
    let mock = MockStripe::default();
    let base_url = mock.serve().await?;
    let provider =
        StripeBillingProvider::new("sk_test_123", Some(base_url))?.with_retry_scale_ms(1);
    let plans = test_plans();
    let growth = plans.by_id("plan_growth_m").ok_or("growth plan")?;
    let scale = plans.by_id("plan_scale_m").ok_or("scale plan")?;
    let now = Utc::now();

    // 1. change_plan preserves existing item quantity (#14483 #5)
    mock.on(
        "GET /subscriptions/sub_1",
        vec![reply(
            200,
            json!({
                "id": "sub_1",
                "status": "active",
                "items": { "data": [{ "id": "si_1", "quantity": 7 }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_1",
        vec![reply(200, json!({ "id": "sub_1", "status": "active" }))],
    );
    provider
        .change_plan(
            "sub_1",
            &[SubscriptionItemSpec {
                item_id: "si_1".into(),
                price_id: "price_scale".into(),
                quantity: Some(7),
            }],
            "price_scale",
        )
        .await?;
    let calls = mock.calls();
    let update_req = calls
        .iter()
        .find(|r| r.method == "POST" && r.path == "/subscriptions/sub_1")
        .ok_or("no sub_1 update")?;
    assert!(update_req.body.contains("items%5B0%5D%5Bquantity%5D=7"));

    // 2. cancel_subscription treats 404 resource_missing / already canceled as Ok(()) (#14483 #6)
    mock.on(
        "DELETE /subscriptions/sub_gone",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "No such subscription: 'sub_gone'",
        )],
    );
    provider.cancel_subscription("sub_gone").await?;
    mock.on(
        "DELETE /subscriptions/sub_canceled",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "Subscription has already been canceled",
        )],
    );
    provider.cancel_subscription("sub_canceled").await?;

    // 3. change_plan_full: active sub swap preserving seats + keeping longer trial (#14483 #5)
    let future_trial = now + ChronoDuration::days(20);
    mock.on(
        "GET /subscriptions/sub_flat",
        vec![reply(
            200,
            json!({
                "id": "sub_flat",
                "customer": "cus_1",
                "status": "trialing",
                "trial_end": future_trial.timestamp(),
                "items": { "data": [{ "id": "si_flat", "quantity": 4, "price": { "id": "plan_growth_m" } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_flat",
        vec![reply(
            200,
            json!({
                "id": "sub_flat",
                "status": "trialing",
                "trial_end": future_trial.timestamp(),
                "items": { "data": [{ "id": "si_flat", "quantity": 4, "price": { "id": "plan_scale_m" } }] }
            }),
        )],
    );
    mock.on(
        "GET /subscriptions/sub_met",
        vec![reply(
            200,
            json!({
                "id": "sub_met",
                "customer": "cus_1",
                "status": "trialing",
                "items": { "data": [{ "id": "si_m1", "price": { "id": "price_m_old" } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_met",
        vec![reply(200, json!({ "id": "sub_met", "status": "trialing" }))],
    );
    mock.on(
        "GET /payment_methods",
        vec![list(
            json!([{ "id": "pm_1", "type": "card", "card": { "last4": "4242" } }]),
            false,
        )],
    );
    let pid_str = Uuid::new_v4().to_string();
    let outcome = provider
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_flat",
            metered_subscription_id: Some("sub_met"),
            server_metered_plans: &[],
            new_plan: scale,
            quantity: 4,
            is_yearly: false,
            end_trial_at: Some(now + ChronoDuration::days(14)),
            require_payment_method: true,
        })
        .await?;
    assert_eq!(outcome.subscription_id, "sub_flat");
    assert_eq!(outcome.metered_subscription_id, "sub_met");

    // 3b. change_plan_full when existing flat & metered subscriptions are canceled -> creates replacements (#14483 #4)
    mock.on(
        "GET /subscriptions/sub_old",
        vec![reply(
            200,
            json!({ "id": "sub_old", "customer": "cus_1", "status": "canceled", "items": { "data": [] } }),
        )],
    );
    mock.on(
        "GET /subscriptions/sub_met_old",
        vec![reply(
            200,
            json!({ "id": "sub_met_old", "customer": "cus_1", "status": "canceled", "items": { "data": [] } }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_new", "status": "active" })),
            reply(200, json!({ "id": "sub_met_new", "status": "active" })),
        ],
    );
    let replaced = provider
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_old",
            metered_subscription_id: Some("sub_met_old"),
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 2,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: false,
        })
        .await?;
    assert_eq!(replaced.subscription_id, "sub_new");
    assert_eq!(replaced.metered_subscription_id, "sub_met_new");

    // 4. extend_trial_to_date: 3-step clear_usage -> metered -> flat-fee with proration_behavior=none (#14484 #4)
    let new_end = now + ChronoDuration::days(30);
    mock.on(
        "GET /subscriptions/sub_ext_flat",
        vec![reply(
            200,
            json!({ "id": "sub_ext_flat", "status": "active", "items": { "data": [{ "id": "si_flat", "price": { "id": "plan_scale_m", "recurring": { "usage_type": "licensed" } } }] } }),
        )],
    );
    mock.on(
        "GET /subscriptions/sub_ext_met",
        vec![reply(
            200,
            json!({ "id": "sub_ext_met", "status": "active", "items": { "data": [{ "id": "si_met", "price": { "id": "price_m_1", "recurring": { "usage_type": "metered" } } }] } }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_ext_met",
        vec![
            reply(200, json!({ "id": "sub_ext_met", "status": "active" })),
            reply(200, json!({ "id": "sub_ext_met", "status": "trialing" })),
        ],
    );
    mock.on(
        "POST /subscriptions/sub_ext_flat",
        vec![reply(
            200,
            json!({ "id": "sub_ext_flat", "status": "trialing" }),
        )],
    );
    provider
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_ext_flat",
            metered_subscription_id: Some("sub_ext_met"),
            trial_ends_at: new_end,
            now,
        })
        .await?;

    // Inactive subscription refused on extend_trial_to_date
    mock.on(
        "GET /subscriptions/sub_dead",
        vec![reply(
            200,
            json!({ "id": "sub_dead", "status": "canceled", "items": { "data": [] } }),
        )],
    );
    assert!(provider
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_dead",
            metered_subscription_id: None,
            trial_ends_at: new_end,
            now,
        })
        .await
        .is_err());

    // 5. update_customer_business_details (#14484 #7)
    mock.on(
        "POST /customers/cus_1",
        vec![reply(200, json!({ "id": "cus_1" }))],
    );
    provider
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_1",
            business_details: "Acme Corp\n123 Main\nSF, CA 94105",
            country_code: Some("us"),
            finance_accounting_email: Some("billing@acme.test, ap@acme.test"),
            send_invoices_by_email: Some(true),
        })
        .await?;

    // 6. create_coupon (#14484 #9)
    mock.on(
        "POST /coupons",
        vec![reply(200, json!({ "id": "cpn_reseller_1" }))],
    );
    let coupon_id = provider
        .create_coupon(ResellerCouponRequest {
            name: "Reseller 100%",
            percent_off: 100.0,
            max_redemptions: Some(1),
            duration_in_months: None,
            metadata: &[("licenseKey", "lic-unit"), ("resellerPlanId", "rp-unit")],
        })
        .await?;
    assert_eq!(coupon_id, "cpn_reseller_1");
    let coupon_call = mock
        .calls()
        .into_iter()
        .rev()
        .find(|c| c.route() == "POST /coupons")
        .ok_or("missing POST /coupons call")?;
    let coupon_form = coupon_call.form();
    assert!(coupon_form.contains(&("metadata[licenseKey]".to_string(), "lic-unit".to_string())));
    assert!(coupon_form.contains(&(
        "metadata[resellerPlanId]".to_string(),
        "rp-unit".to_string()
    )));
    Ok(())
}

#[tokio::test]
async fn wave3f_pg_billing_jobs_hooks_and_reseller_routes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mock = MockStripe::default();
    let base_url = mock.serve().await?;
    let stripe_prov =
        Arc::new(StripeBillingProvider::new("sk_test_w3f", Some(base_url))?.with_retry_scale_ms(1));
    let mailer = Arc::new(RecordingMailer::default());
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let plans = test_plans();
    let billing_settings = BillingSettings {
        enabled: true,
        ..BillingSettings::default()
    };
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let payg = PgPayAsYouGoService::new(store.clone(), Some(cache.clone()), plans.clone());
    let billing_service = BillingService::new(billing_settings.clone(), Some(stripe_prov.clone()));
    let semaphore = Arc::new(Semaphore::in_process());
    let now = Utc::now();

    // Seed Owner user + Project (missing customer initially for repair test)
    let owner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Owner', 'owner@w3f.test', 'owner-w3f', true)"#,
    )
    .bind(owner_id)
    .execute(&pool)
    .await?;

    let orphan_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId", "createdByUserId")
           VALUES ($1, 1, 'Orphan', 'orphan', 'plan_growth_m', $2)"#,
    )
    .bind(orphan_proj)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // Repair missing Stripe customer (#14483 #1)
    mock.on(
        "POST /customers",
        vec![reply(200, json!({ "id": "cus_repaired" }))],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_rep_flat", "status": "trialing" })),
            reply(200, json!({ "id": "sub_rep_met", "status": "trialing" })),
        ],
    );
    let repaired = store
        .repair_projects_missing_stripe_customer(&billing_service, &plans, &billing_settings)
        .await?;
    assert_eq!(repaired, 1);

    // Seed active project with Scale plan, Owners team, monitors (1 Manual + 2 Website), telemetry usage
    let proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "planName", "paymentProviderPlanId",
            "paymentProviderCustomerId", "paymentProviderSubscriptionId",
            "paymentProviderMeteredSubscriptionId", "paymentProviderSubscriptionStatus",
            "paymentProviderMeteredSubscriptionStatus", "paymentProviderHasPaymentMethod",
            "paymentProviderSubscriptionSeats", "smsOrCallCurrentBalanceInUSDCents",
            "aiCurrentBalanceInUSDCents", "isBlocked", "meteredBillingStartsAt")
           VALUES ($1, 1, 'Acme', 'acme', 'Scale', 'plan_scale_m',
                   'cus_acme', 'sub_acme', 'sub_acme_met', 'active', 'active', true,
                   3, 500, 100, false, NOW() - INTERVAL '30 days')"#,
    )
    .bind(proj)
    .execute(&pool)
    .await?;
    let owners_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'owners')"#,
    )
    .bind(owners_team)
    .bind(proj)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission)
           VALUES ($1, 1, $2, $3, 'ProjectOwner')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(owners_team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .bind(owners_team)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // 1. Active monitors count excludes Manual monitors (#14484 #2)
    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Operational', 'op', '#2ab57d', true, 1)"#,
    )
    .bind(ms_id)
    .bind(proj)
    .execute(&pool)
    .await?;
    for (mtype, name, slug) in [
        ("Manual", "Manual Mon", "mon-manual"),
        ("Website", "Web Mon 1", "mon-web-1"),
        ("API", "API Mon 2", "mon-api-2"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "disableActiveMonitoring")
               VALUES ($1, 1, $2, $3, $4, $5, $6, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(proj)
        .bind(name)
        .bind(slug)
        .bind(mtype)
        .bind(ms_id)
        .execute(&pool)
        .await?;
    }
    assert_eq!(store.count_active_monitors(proj).await?, 2);

    // 2. Telemetry cost calculation, staging, spend alert evaluation & metered reporting (#14484 #1)
    assert!((calculate_telemetry_usage_cost_usd(10.0, 15, true) - 1.0).abs() < 1e-6);
    assert!(
        (calculate_telemetry_usage_cost_usd(10.0, 3, true) - (10.0 * 0.10 * (7.0 / 15.0))).abs()
            < 1e-6
    );
    assert_eq!(calculate_telemetry_usage_cost_usd(10.0, 15, false), 0.0);

    let today_utc = now.format("%Y-%m-%d").to_string();
    let eval_high = evaluate_telemetry_spend_alert(
        &[TelemetrySpendRow {
            utc_day: today_utc.clone(),
            product_type: "Logs".into(),
            total_cost_in_usd: 75.0,
        }],
        now,
    );
    assert_eq!(eval_high.milestone_usd, Some(50.0));

    let entity_id = Uuid::new_v4();
    store
        .stage_telemetry_usage_row(
            proj,
            entity_id,
            Some("Service"),
            &today_utc,
            ProductType::Logs,
            15,
            600.0,
            true,
        )
        .await?;
    let logs_price = billing_service.metered_plan(ProductType::Logs).price_id;
    let mon_price = billing_service
        .metered_plan(ProductType::ActiveMonitoring)
        .price_id;
    mock.on(
        "GET /payment_methods",
        vec![
            list(
                json!([{ "id": "pm_acme", "type": "card", "card": { "last4": "4242" } }]),
                false,
            ),
            list(
                json!([{ "id": "pm_acme", "type": "card", "card": { "last4": "4242" } }]),
                false,
            ),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_acme_met",
        vec![
            reply(
                200,
                json!({
                    "id": "sub_acme_met",
                    "customer": "cus_acme",
                    "status": "active",
                    "items": { "data": [
                        { "id": "si_logs", "price": { "id": logs_price } },
                        { "id": "si_mon", "price": { "id": mon_price } }
                    ] }
                }),
            ),
            reply(
                200,
                json!({
                    "id": "sub_acme_met",
                    "customer": "cus_acme",
                    "status": "active",
                    "items": { "data": [
                        { "id": "si_logs", "price": { "id": logs_price } },
                        { "id": "si_mon", "price": { "id": mon_price } }
                    ] }
                }),
            ),
        ],
    );
    mock.on(
        "POST /subscription_items/si_logs/usage_records",
        vec![reply(200, json!({ "id": "mbur_1" }))],
    );
    mock.on(
        "POST /subscription_items/si_mon/usage_records",
        vec![reply(200, json!({ "id": "mbur_mon" }))],
    );
    let reported = store
        .report_telemetry_metered_plan_with_alerts(
            &billing_service,
            &payg,
            Some(cache.as_ref()),
            &semaphore,
            Some(mailer.as_ref()),
            "https://oneuptime.test",
            now,
            false,
        )
        .await?;
    assert!(reported >= 1);
    assert!(mailer
        .sent()
        .iter()
        .any(|m| m.template == "TelemetrySpendAlert.hbs"));

    // 3. EnterpriseBillingProvider trait delegations + AI balance atomic recharge (#14484 #6)
    let ent_prov = EnterpriseBillingProvider::new(
        stripe_prov.clone(),
        pool.clone(),
        Some(mailer.clone()),
        "https://oneuptime.test",
    );
    mock.on(
        "POST /customers/cus_acme",
        vec![reply(200, json!({ "id": "cus_acme" }))],
    );
    ent_prov
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_acme",
            business_details: "Acme Inc",
            country_code: Some("US"),
            finance_accounting_email: None,
            send_invoices_by_email: None,
        })
        .await?;
    mock.on(
        "POST /coupons",
        vec![reply(200, json!({ "id": "cpn_ent" }))],
    );
    assert_eq!(
        ent_prov
            .create_coupon(ResellerCouponRequest {
                name: "R",
                percent_off: 50.0,
                max_redemptions: None,
                duration_in_months: Some(3),
                metadata: &[],
            })
            .await?,
        "cpn_ent"
    );
    mock.on(
        "GET /payment_methods",
        vec![list(
            json!([{ "id": "pm_acme", "type": "card", "card": { "last4": "4242" } }]),
            false,
        )],
    );
    mock.on(
        "POST /invoices",
        vec![reply(200, json!({ "id": "in_ai_1", "status": "draft" }))],
    );
    mock.on(
        "POST /invoiceitems",
        vec![reply(200, json!({ "id": "ii_ai_1" }))],
    );
    mock.on(
        "POST /invoices/in_ai_1/finalize",
        vec![reply(200, json!({ "id": "in_ai_1", "status": "open" }))],
    );
    mock.on(
        "POST /invoices/in_ai_1/pay",
        vec![reply(200, json!({ "id": "in_ai_1", "status": "paid" }))],
    );
    let recharger = PgNotificationRechargeService::new(
        store.clone(),
        semaphore.clone(),
        Some(mailer.clone()),
        "https://oneuptime.test",
    );
    let new_ai_bal = recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: proj,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true,
            },
            &ent_prov,
        )
        .await?;
    assert_eq!(new_ai_bal, 2600); // 100 cents + $25 (2500 cents)

    // 4. extend_project_trial
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" (_id, version, "projectId", name, "bearerToken")
           VALUES ($1, 1, $2, 'Corp SCIM', 'tok-hash')"#,
    )
    .bind(Uuid::new_v4())
    .bind(proj)
    .execute(&pool)
    .await?;
    mock.on(
        "GET /subscriptions/sub_acme",
        vec![reply(
            200,
            json!({
                "id": "sub_acme",
                "customer": "cus_acme",
                "status": "active",
                "items": { "data": [{ "id": "si_acme", "quantity": 3, "price": { "id": "plan_growth_m", "recurring": { "usage_type": "licensed" } } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_acme",
        vec![reply(
            200,
            json!({ "id": "sub_acme", "status": "trialing" }),
        )],
    );
    mock.on(
        "GET /subscriptions/sub_acme_met",
        vec![reply(
            200,
            json!({
                "id": "sub_acme_met",
                "customer": "cus_acme",
                "status": "active",
                "items": { "data": [{ "id": "si_am", "price": { "id": "price_old", "recurring": { "usage_type": "metered" } } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_acme_met",
        vec![reply(
            200,
            json!({ "id": "sub_acme_met", "status": "trialing" }),
        )],
    );
    let ext_end = now + ChronoDuration::days(21);
    store
        .extend_project_trial(proj, ext_end, stripe_prov.as_ref(), now)
        .await?;

    // 5. Webhook invoice amount stored in cents + invoice_pdf preferred (#14484 #9)
    store
        .apply_webhook_event(
            &StripeWebhookEvent {
                id: "evt_cents_1".into(),
                event_type: "invoice.paid".into(),
                data: json!({
                    "object": {
                        "id": "in_cents_1",
                        "customer": "cus_acme",
                        "subscription": "sub_acme",
                        "amount_due": 4250,
                        "amount_paid": 4250,
                        "currency": "usd",
                        "status": "paid",
                        "hosted_invoice_url": "https://stripe.test/hosted",
                        "invoice_pdf": "https://stripe.test/download.pdf",
                        "number": "INV-4250"
                    }
                }),
            },
            now,
        )
        .await?;
    let (stored_amt, stored_url): (f64, Option<String>) = sqlx::query_as(
        r#"SELECT amount::float8, "downloadableLink" FROM "BillingInvoice"
           WHERE "paymentProviderInvoiceId" = 'in_cents_1' LIMIT 1"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!((stored_amt - 4250.0).abs() < 1e-6);
    assert_eq!(
        stored_url.as_deref(),
        Some("https://stripe.test/download.pdf")
    );

    // 6. Ended subscription reactivation via refresh_subscription_status_with_plans (#14483 #4)
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled', "paymentProviderPlanId" = 'plan_growth_m' WHERE _id = $1"#,
    )
    .bind(proj)
    .execute(&pool)
    .await?;
    mock.on(
        "GET /payment_methods",
        vec![list(
            json!([{ "id": "pm_acme", "type": "card", "card": { "last4": "4242" } }]),
            false,
        )],
    );
    mock.on("GET /invoices", vec![list(json!([]), false)]);
    mock.on(
        "GET /subscriptions/sub_acme",
        vec![
            reply(
                200,
                json!({ "id": "sub_acme", "customer": "cus_acme", "status": "canceled", "items": { "data": [] } }),
            ),
            reply(
                200,
                json!({ "id": "sub_acme", "customer": "cus_acme", "status": "canceled", "items": { "data": [] } }),
            ),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_acme_met",
        vec![reply(
            200,
            json!({ "id": "sub_acme_met", "customer": "cus_acme", "status": "canceled", "items": { "data": [] } }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_reactivated", "status": "active" })),
            reply(
                200,
                json!({ "id": "sub_met_reactivated", "status": "active" }),
            ),
        ],
    );
    store
        .refresh_subscription_status_with_plans(
            proj,
            stripe_prov.as_ref(),
            &plans,
            &billing_settings,
            &semaphore,
            now,
        )
        .await?;
    let new_sub_id: Option<String> = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionId" FROM "Project" WHERE _id = $1"#,
    )
    .bind(proj)
    .fetch_one(&pool)
    .await?;
    assert_eq!(new_sub_id.as_deref(), Some("sub_reactivated"));

    // 7. Billing ModelHooks: Free plan limits on Monitor (10), StatusPage (1), StatusPageSubscriber (100), TelemetryIngestionKey (PAYG), Project delete logging
    let free_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "paymentProviderCustomerId", "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt")
           VALUES ($1, 1, 'FreeProj', 'free-proj', 'Free', 'cus_free', false, NOW())"#,
    )
    .bind(free_proj)
    .execute(&pool)
    .await?;
    let runtime_cell = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(stripe_prov.clone()),
        cache: Some(cache),
        semaphore: semaphore.clone(),
        plans: plans.clone(),
        ..BillingHookRuntime::default()
    }));
    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, runtime_cell)?;
    let cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let service = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let root = InteractionProps::root();

    // StatusPage Free cap = 1
    let sp_table = find_table(STATUS_PAGE_TABLE).ok_or("StatusPage")?;
    let mut sp1 = PgRow::new();
    sp1.insert("projectId".into(), json!(free_proj.to_string()));
    sp1.insert("name".into(), json!("SP1"));
    sp1.insert("slug".into(), json!("sp1"));
    let created_sp = service
        .create(sp_table, sp1, &root, Vec::new())
        .await?
        .record;
    let sp_id = created_sp["_id"].as_str().ok_or("sp id")?.to_string();
    let mut sp2 = PgRow::new();
    sp2.insert("projectId".into(), json!(free_proj.to_string()));
    sp2.insert("name".into(), json!("SP2"));
    sp2.insert("slug".into(), json!("sp2"));
    assert!(matches!(
        service.create(sp_table, sp2, &root, Vec::new()).await,
        Err(DbError::BadData(_))
    ));

    // TelemetryIngestionKey requires PAYG card -> refused with PaymentRequired for free_proj without card!
    let tik_table = find_table(TELEMETRY_INGESTION_KEY_TABLE).ok_or("TelemetryIngestionKey")?;
    let mut tik = PgRow::new();
    tik.insert("projectId".into(), json!(free_proj.to_string()));
    tik.insert("name".into(), json!("Key 1"));
    assert!(matches!(
        service.create(tik_table, tik, &root, Vec::new()).await,
        Err(DbError::PaymentRequired(_))
    ));

    // Monitor: non-Manual refused with PaymentRequired without card on PAYG
    let mon_table = find_table(MONITOR_TABLE).ok_or("Monitor")?;
    let mut web_mon = PgRow::new();
    web_mon.insert("projectId".into(), json!(free_proj.to_string()));
    web_mon.insert("name".into(), json!("Web"));
    web_mon.insert("slug".into(), json!("web-free"));
    web_mon.insert("monitorType".into(), json!("Website"));
    assert!(matches!(
        service.create(mon_table, web_mon, &root, Vec::new()).await,
        Err(DbError::PaymentRequired(_))
    ));

    // StatusPageSubscriber Free cap = 100
    let sub_table = find_table(STATUS_PAGE_SUBSCRIBER_TABLE).ok_or("StatusPageSubscriber")?;
    for i in 0..100 {
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" (_id, version, "projectId", "statusPageId", "subscriberEmail")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(free_proj)
        .bind(Uuid::parse_str(&sp_id)?)
        .bind(format!("s{i}@free.test"))
        .execute(&pool)
        .await?;
    }
    let mut sub101 = PgRow::new();
    sub101.insert("projectId".into(), json!(free_proj.to_string()));
    sub101.insert("statusPageId".into(), json!(sp_id));
    sub101.insert("subscriberEmail".into(), json!("s101@free.test"));
    assert!(matches!(
        service.create(sub_table, sub101, &root, Vec::new()).await,
        Err(DbError::BadData(_))
    ));

    // Project delete logs DeletedProject row (#14483 #6)
    let proj_table = find_table(PROJECT_TABLE).ok_or("Project")?;
    let mut del_q = Map::new();
    del_q.insert("_id".into(), json!(free_proj.to_string()));
    service
        .delete_by(proj_table, DeleteBy::new(del_q, root.clone()))
        .await?;
    let deleted_log_count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "DeletedProject" WHERE "projectId" = $1"#)
            .bind(free_proj)
            .fetch_one(&pool)
            .await?;
    assert_eq!(deleted_log_count, 1);

    // 8. Reseller plan action route POST /reseller-plan/action/:resellerId (#14484 #9)
    let reseller_id = Uuid::new_v4();
    let reseller_plan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password, "changePlanLink", "enableTelemetryFeatures", "hidePhoneNumberOnSignup")
           VALUES ($1, 1, 'appsumo', 'AppSumo', 'AppSumo reseller', 'as_user', 'as_pass', 'https://appsumo.test', true, false)"#,
    )
    .bind(reseller_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResellerPlan" (_id, version, "resellerId", "planId", name, "planType", description, "monitorLimit", "teamMemberLimit")
           VALUES ($1, 1, $2, 'tier1', 'Tier 1', 'Growth', 'Tier 1 desc', 50, 5)"#,
    )
    .bind(reseller_plan_id)
    .bind(reseller_id)
    .execute(&pool)
    .await?;
    let ids = Identities::new();
    let user_hdr = ids.user()?;
    let signing_key = TokenSigningKey::from_encryption_secret(Some("reseller-test-signing-key-01"));
    let reseller_token = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "appsumo".to_string(),
        },
        3600,
        None,
    )?;
    let reseller_auth = format!("Bearer {reseller_token}");
    let other_reseller_token = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "other-partner".to_string(),
        },
        3600,
        None,
    )?;
    let other_reseller_auth = format!("Bearer {other_reseller_token}");
    // Regular user session JWT signed with the SAME key must still be rejected (wrong purpose -> 401).
    let same_key_user_jwt = JsonWebToken::sign_user_login_token(
        &signing_key,
        &UserSessionClaims {
            user_id: Uuid::new_v4().to_string(),
            session_id: Uuid::new_v4().to_string(),
            email: "user@example.test".to_string(),
            name: "Regular User".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            signed_in_at: None,
            last_active_at: None,
        },
        900,
        None,
    )?;
    let same_key_user_auth = format!("Bearer {same_key_user_jwt}");

    let billing_state = Arc::new(
        PgBillingApiState::new(true, "whsec_test", Some(stripe_prov.clone()), store.clone())
            .with_plans(plans.clone())
            .with_mailer(Some(mailer.clone()))
            .with_dashboard_url("https://oneuptime.test")
            .with_token_signing_key(signing_key),
    );
    let router = build_pg_billing_router(billing_state, ids.auth());

    // Regular signed-in user session (different key or same key) is rejected with 401 (#16103).
    let activate_payload = json!({
        "action": "activate",
        "plan_id": "tier1",
        "uuid": "license-key-1",
        "activation_email": "buyer+1@appsumo.test"
    });
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/appsumo",
            &[user_hdr],
            Some(activate_payload.clone()),
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/appsumo",
            &[("authorization", same_key_user_auth.as_str())],
            Some(activate_payload.clone()),
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );
    // Reseller JWT for a different reseller is rejected with 403 (#16103).
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/appsumo",
            &[("authorization", other_reseller_auth.as_str())],
            Some(activate_payload.clone()),
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );

    mock.on(
        "POST /coupons",
        vec![reply(200, json!({ "id": "cpn_as_1" }))],
    );
    let (st, _, body) = send_json(
        &router,
        "POST",
        "/reseller-plan/action/appsumo",
        &[("authorization", reseller_auth.as_str())],
        Some(activate_payload),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED, "reseller activate failed: {body}");
    assert_eq!(body["message"], json!("product activated"));
    assert_eq!(
        body["redirect_url"],
        json!("https://oneuptime.test/accounts/register?email=buyer%2B1%40appsumo.test&promoCode=cpn_as_1&partnerId=appsumo")
    );
    // Verify Stripe coupon creation included licenseKey & resellerPlanId metadata (#16103).
    let activate_coupon_call = mock
        .calls()
        .into_iter()
        .rev()
        .find(|c| c.route() == "POST /coupons")
        .ok_or("missing activate POST /coupons call")?;
    let activate_form = activate_coupon_call.form();
    assert!(activate_form.contains(&(
        "metadata[licenseKey]".to_string(),
        "license-key-1".to_string()
    )));
    assert!(activate_form.contains(&(
        "metadata[resellerPlanId]".to_string(),
        reseller_plan_id.to_string()
    )));
    Ok(())
}

#[tokio::test]
async fn wave3f_scim_full_parity_and_rehash() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "seatLimit")
           VALUES ($1, 1, 'ScimCorp', 'scim-corp', 'Scale', 2)"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    for severities in ["IncidentSeverity", "AlertSeverity"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{severities}" (_id, version, "projectId", name, slug, color, "order")
               VALUES ($1, 1, $2, 'Critical', 'critical', '#ff0000', 1),
                      ($3, 1, $2, 'Minor', 'minor', '#ffcc00', 2)"#
        )))
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;
    }
    let default_team = Uuid::new_v4();
    let owners_team = Uuid::new_v4();
    let manual_team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "shouldHaveAtLeastOneMember")
           VALUES ($1, 1, $4, 'Members', 'members', false),
                  ($2, 1, $4, 'Owners', 'owners', true),
                  ($3, 1, $4, 'Manual', 'manual', false)"#,
    )
    .bind(default_team)
    .bind(owners_team)
    .bind(manual_team)
    .bind(project_id)
    .execute(&pool)
    .await?;

    // Project SCIM with token hashed under PREVIOUS secret -> rehash on use! (#14489 #9)
    let scim_id = Uuid::new_v4();
    let plain_token = "scim-rotatable-bearer-token-3f";
    let old_hash = hash_scim_bearer_token(plain_token, "old-secret");
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM"
           (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'Okta', $3, true, true, false)"#,
    )
    .bind(scim_id)
    .bind(project_id)
    .bind(&old_hash)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectScimTeam" ("projectScimId", "teamId") VALUES ($1, $2), ($1, $3)"#,
    )
    .bind(scim_id)
    .bind(default_team)
    .bind(owners_team)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "EncryptionSecretPendingRehash"
           (_id, version, "credentialTable", "credentialColumn", "credentialId")
           VALUES ($1, 1, $2, 'bearerToken', $3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT_SCIM_TABLE)
    .bind(scim_id)
    .execute(&pool)
    .await?;

    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug, "requireSsoForLogin")
           VALUES ($1, 1, $2, 'Acme Status', 'acme-status', false)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let sp_scim_id = Uuid::new_v4();
    let sp_token = "sp-bearer-3f";
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM"
           (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'SP Okta', $4, true, true)"#,
    )
    .bind(sp_scim_id)
    .bind(project_id)
    .bind(sp_id)
    .bind(hash_scim_bearer_token(sp_token, "new-secret"))
    .execute(&pool)
    .await?;

    let mailer = Arc::new(RecordingMailer::default());
    let license = make_license_provider(Some(5))?;
    let store = Arc::new(
        scim_store(&pool, false)?
            .with_encryption_secrets("new-secret".into(), Some("old-secret".into()))
            .with_mailer(mailer.clone(), "https://oneuptime.test".into()),
    );
    let state = Arc::new(PgScimApiState {
        license: license.clone(),
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("secret")),
        public_url: "https://oneuptime.test".into(),
        store: store.clone(),
    });
    let app = build_pg_scim_identity_router(state);
    let auth_hdr = format!("Bearer {plain_token}");
    let sp_auth_hdr = format!("Bearer {sp_token}");

    // 1. Auth with previous secret triggers rehash-on-use (#14489 #9)
    let (st, _, spc) = send_json(
        &app,
        "GET",
        &format!("/scim/v2/{scim_id}/ServiceProviderConfig"),
        &[("authorization", &auth_hdr)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(spc["authenticationSchemes"].is_array());
    let stored_after: String =
        sqlx::query_scalar(r#"SELECT "bearerToken" FROM "ProjectSCIM" WHERE _id = $1"#)
            .bind(scim_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        stored_after,
        hash_scim_bearer_token(plain_token, "new-secret")
    );
    let pending_left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EncryptionSecretPendingRehash" WHERE "credentialId" = $1"#,
    )
    .bind(scim_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(pending_left, 0);

    // 2. Non-email userName with no emails -> 400 invalidValue (#14489 #4)
    let (st, _, _) = send_json(
        &app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[("authorization", &auth_hdr)],
        Some(json!({ "userName": "jdoe" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 3. "jdoe" with emails -> creates verified User with password + default notification rules + Location header! (#14489 #1, #4, #12)
    let (st, hdrs, jdoe) = send_json(
        &app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[("authorization", &auth_hdr)],
        Some(json!({
            "userName": "jdoe",
            "externalId": "ExtCase123",
            "name": { "givenName": "Jane", "familyName": "Doe" },
            "emails": [{ "value": "jdoe@scim.test", "type": "work", "primary": true }],
            "phoneNumbers": [{ "value": "+14155550101", "type": "work", "primary": true }],
            "active": true
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    assert!(hdrs.get(header::LOCATION).is_some());
    assert_eq!(jdoe["userName"], json!("jdoe"));
    assert_eq!(jdoe["externalId"], json!("ExtCase123"));
    // Answered with what the identity provider sent (no display name), its name formatted.
    assert!(jdoe.get("displayName").is_none(), "{jdoe}");
    assert_eq!(jdoe["name"]["formatted"], json!("Jane Doe"));
    assert!(jdoe.get("unassignedTeam").is_none());
    let jdoe_id = Uuid::parse_str(jdoe["id"].as_str().ok_or("jdoe id")?)?;

    // Check User row is verified with generated password + notification rules seeded!
    let (verified, pw_gen): (bool, bool) = sqlx::query_as(
        r#"SELECT "isEmailVerified", "isPasswordGenerated" FROM "User" WHERE _id = $1"#,
    )
    .bind(jdoe_id)
    .fetch_one(&pool)
    .await?;
    assert!(verified && pw_gen);
    // Incidents, alerts and the episodes of both, in each of two severities; and the two rules
    // about shifts, which have none.
    let rules: (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE "incidentSeverityId" IS NULL AND "alertSeverityId" IS NULL)
           FROM "UserNotificationRule" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(jdoe_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rules, (10, 2));

    // 4. Duplicate POST -> 409 uniqueness (#14489 #6)
    let (st, _, dup_err) = send_json(
        &app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[("authorization", &auth_hdr)],
        Some(json!({
            "userName": "jdoe",
            "emails": [{ "value": "jdoe@scim.test", "primary": true }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(dup_err["scimType"], json!("uniqueness"));

    // 5. Case-sensitive externalId filter + pagination (#14489 #12)
    let (_, _, exact_hit) = send_json(
        &app,
        "GET",
        &format!(
            "/scim/v2/{scim_id}/Users?filter=externalId%20eq%20%22ExtCase123%22&startIndex=1&count=1"
        ),
        &[("authorization", &auth_hdr)],
        None,
    )
    .await?;
    assert_eq!(exact_hit["totalResults"], json!(1));
    assert_eq!(exact_hit["itemsPerPage"], json!(1));
    assert_eq!(exact_hit["startIndex"], json!(1));
    let (_, _, wrong_case) = send_json(
        &app,
        "GET",
        &format!("/scim/v2/{scim_id}/Users?filter=externalId%20eq%20%22extcase123%22"),
        &[("authorization", &auth_hdr)],
        None,
    )
    .await?;
    assert_eq!(wrong_case["totalResults"], json!(0));

    // 6. PATCH userName/emails/externalId/phoneNumbers/name updates ProjectSCIMUser & managed User (#14489 #3)
    let (st, _, patched) = send_json(
        &app,
        "PATCH",
        &format!("/scim/v2/{scim_id}/Users/{jdoe_id}"),
        &[("authorization", &auth_hdr)],
        Some(json!({
            "Operations": [
                { "op": "replace", "path": "userName", "value": "jane.updated@scim.test" },
                { "op": "replace", "path": "externalId", "value": "ExtUpdated" },
                { "op": "replace", "path": "name.formatted", "value": "Jane M. Doe" },
                { "op": "replace", "path": "phoneNumbers[type eq \"work\"].value", "value": "+14155550999" }
            ]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(patched["userName"], json!("jane.updated@scim.test"));
    assert_eq!(patched["externalId"], json!("ExtUpdated"));
    let (u_email, u_name, u_phone): (String, Option<String>, Option<String>) =
        sqlx::query_as(r#"SELECT email, name, "companyPhoneNumber" FROM "User" WHERE _id = $1"#)
            .bind(jdoe_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(u_email, "jane.updated@scim.test");
    assert_eq!(u_name.as_deref(), Some("Jane M. Doe"));
    assert_eq!(u_phone.as_deref(), Some("+14155550999"));

    // 7. A deactivation that would take the last member out of a team that must keep one (Owners)
    //    is refused whole, as Node's TeamMemberService refused it: every membership stays, the
    //    one the identity provider never wrote included (#14489 #5).
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(manual_team)
    .bind(jdoe_id)
    .execute(&pool)
    .await?;
    let (st, _, _) = send_json(
        &app,
        "PATCH",
        &format!("/scim/v2/{scim_id}/Users/{jdoe_id}"),
        &[("authorization", &auth_hdr)],
        Some(json!({ "Operations": [{ "op": "replace", "path": "active", "value": false }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let remaining_teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(jdoe_id)
    .fetch_all(&pool)
    .await?;
    assert!(remaining_teams.contains(&owners_team));
    assert!(remaining_teams.contains(&manual_team));
    assert!(remaining_teams.contains(&default_team));

    // 8. Project.seatLimit = 2: 2nd user succeeds, 3rd user refused (#14489 #7)
    let (st, _, _) = send_json(
        &app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[("authorization", &auth_hdr)],
        Some(json!({ "userName": "second@scim.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _, _) = send_json(
        &app,
        "POST",
        &format!("/scim/v2/{scim_id}/Users"),
        &[("authorization", &auth_hdr)],
        Some(json!({ "userName": "third-over-limit@scim.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 9. Status Page SCIM: invalid email -> 400; emails[0] -> 201 + password + welcome email; PATCH email -> 200; DELETE hard-deletes (#14489 #11)
    let (st, _, bad_sp) = send_json(
        &app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[("authorization", &sp_auth_hdr)],
        Some(json!({ "userName": "not-an-email" })),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(bad_sp["detail"], json!("Email is not in valid format"));

    let (st, _, sp_u) = send_json(
        &app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users"),
        &[("authorization", &sp_auth_hdr)],
        Some(json!({ "emails": [{ "value": "reader@sp3f.test" }] })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let sp_uid = Uuid::parse_str(sp_u["id"].as_str().ok_or("sp uid")?)?;
    assert!(mailer
        .sent()
        .iter()
        .any(|m| m.template == "StatusPageWelcomeEmail.hbs" && m.to == "reader@sp3f.test"));
    let (st, _, sp_patched) = send_json(
        &app,
        "PATCH",
        &format!("/status-page-scim/v2/{sp_scim_id}/Users/{sp_uid}"),
        &[("authorization", &sp_auth_hdr)],
        Some(json!({
            "Operations": [{ "op": "replace", "path": "userName", "value": "reader2@sp3f.test" }]
        })),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_patched["userName"], json!("reader2@sp3f.test"));

    // 10. OAuth token endpoint accepts JSON body (#14489 #12)
    let (st, _, tok_err) = send_json(
        &app,
        "POST",
        "/scim/oauth/token",
        &[],
        Some(
            json!({ "grant_type": "client_credentials", "client_id": "bad", "client_secret": "bad" }),
        ),
    )
    .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(tok_err["error"], json!("invalid_client"));

    // 11. repair_unverified_scim_users repairs legacy unverified SCIM account (#14489 #1)
    let unv_uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Legacy', 'legacy-unv@scim.test', 'legacy-unv', false)"#,
    )
    .bind(unv_uid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIMUser" (_id, version, "projectId", "projectScimId", "userId", "isActive", "userName")
           VALUES ($1, 1, $2, $3, $4, true, 'legacy-unv@scim.test')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(scim_id)
    .bind(unv_uid)
    .execute(&pool)
    .await?;
    assert_eq!(store.repair_unverified_scim_users().await?, 1);
    Ok(())
}

#[tokio::test]
async fn wave3f_marketplace_project_creation_seeds_full_defaults() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgMarketplaceStore::new(pool.clone());

    let creator_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Buyer', 'buyer@mp.test', 'buyer-mp', true)"#,
    )
    .bind(creator_id)
    .execute(&pool)
    .await?;

    // 1. A project made for a marketplace purchase seeds Owners/Admin/Members teams, permissions, states, severities, checklist (#14486 #1)
    let sub_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, marketplace, "externalSubscriptionId", status)
           VALUES ($1, 1, 'AWS', 'aws-sub-defaults', 'Pending')"#,
    )
    .bind(sub_id)
    .execute(&pool)
    .await?;
    let scale = SubscriptionPlan::from_env_value("Scale,plan_scale_m,plan_scale_y,49,490,3,14");
    let created_pid = store
        .link_to_project(PurchaseLink {
            purchase_id: sub_id,
            marketplace: CloudMarketplaceKind::Aws,
            user_id: creator_id,
            target: LinkTarget::New {
                name: "AWS Seeded Project",
                plan: &scale,
            },
            facts: &MarketplacePurchaseFacts::default(),
            now: Utc::now(),
        })
        .await?
        .project_id;
    let (plan_id, billed_by, trial_ends_at): (
        Option<String>,
        Option<String>,
        Option<DateTime<Utc>>,
    ) = sqlx::query_as(
        r#"SELECT "paymentProviderPlanId", "billingMarketplace", "trialEndsAt"
               FROM "Project" WHERE _id = $1"#,
    )
    .bind(created_pid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(plan_id.as_deref(), Some("plan_scale_m"));
    assert_eq!(billed_by.as_deref(), Some("AWS"));
    assert!(trial_ends_at.is_some_and(|ends| ends > Utc::now() + ChronoDuration::days(13)));

    for (table, min_rows) in [
        ("Team", 3i64),
        ("TeamPermission", 3),
        ("TeamMember", 1),
        ("MonitorStatus", 2),
        ("IncidentState", 3),
        ("AlertState", 3),
        ("IncidentSeverity", 2),
        ("AlertSeverity", 2),
        ("ScheduledMaintenanceState", 4),
        ("IncidentPostmortemStatus", 3),
        ("IncidentRole", 1),
        ("SecurityCasePriority", 3),
        ("SecurityCaseStatus", 3),
    ] {
        let sql = format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        );
        let count: i64 = sqlx::query_scalar(AssertSqlSafe(sql))
            .bind(created_pid)
            .fetch_one(&pool)
            .await?;
        assert!(
            count >= min_rows,
            "expected >= {min_rows} seeded rows in {table} for marketplace project, got {count}"
        );
    }

    // A Vercel resource's project is made the same way: `vercel_marketplace.rs` checks it.
    Ok(())
}

#[tokio::test]
async fn wave3f_100_percent_coverage_edges() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mock = MockStripe::default();
    let base_url = mock.serve().await?;
    let stripe_prov = Arc::new(
        StripeBillingProvider::new("sk_test_cov", Some(base_url.clone()))?.with_retry_scale_ms(1),
    );
    let mailer = Arc::new(RecordingMailer::default());
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let plans = test_plans();
    let billing_settings = BillingSettings {
        enabled: true,
        ..BillingSettings::default()
    };
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let payg = PgPayAsYouGoService::new(store.clone(), Some(cache.clone()), plans.clone());
    let billing_service = BillingService::new(billing_settings.clone(), Some(stripe_prov.clone()));
    let semaphore = Arc::new(Semaphore::in_process());
    let now = Utc::now();

    // =========================================================================
    // 1. stripe_calls.rs edge branches (24 lines)
    // =========================================================================
    let bad_plan = SubscriptionPlan::from_env_value("Bad,,,0,0,0,0");
    let growth = plans.by_id("plan_growth_m").ok_or("growth")?;
    let pid_str = Uuid::new_v4().to_string();

    // 1a. change_plan_full: is_yearly=true, metered_subscription_id=None, invalid plan ID -> Err
    mock.on(
        "GET /subscriptions/sub_badp",
        vec![reply(
            200,
            json!({ "id": "sub_badp", "customer": "cus_b", "status": "active", "items": { "data": [] } }),
        )],
    );
    assert!(stripe_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_badp",
            metered_subscription_id: None,
            server_metered_plans: &[],
            new_plan: &bad_plan,
            quantity: 1,
            is_yearly: true,
            end_trial_at: None,
            require_payment_method: false,
        })
        .await
        .is_err());

    // 1b. change_plan_full: yearly swap extending trial (`end_trial_at > flat_trial_end`), metered=None -> creates metered sub without replacedSubscriptionId
    let earlier_trial = now + ChronoDuration::days(5);
    let longer_trial = now + ChronoDuration::days(15);
    mock.on(
        "GET /subscriptions/sub_ext",
        vec![reply(
            200,
            json!({
                "id": "sub_ext",
                "customer": "cus_b",
                "status": "trialing",
                "trial_end": earlier_trial.timestamp(),
                "items": { "data": [{ "id": "si_e1", "quantity": 2, "price": { "id": "plan_growth_m" } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_ext",
        vec![reply(200, json!({ "id": "sub_ext", "status": "trialing" }))],
    );
    mock.on(
        "POST /subscriptions",
        vec![reply(
            200,
            json!({ "id": "sub_met_fresh", "status": "trialing" }),
        )],
    );
    let ext_out = stripe_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_ext",
            metered_subscription_id: None,
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 2,
            is_yearly: true,
            end_trial_at: Some(longer_trial),
            require_payment_method: false,
        })
        .await?;
    assert_eq!(ext_out.metered_subscription_id, "sub_met_fresh");

    // 1c. change_plan_full: active flat sub with empty items -> creates replacement + cancels old (cancel fails -> pending_cancel)
    mock.on(
        "GET /subscriptions/sub_empty_items",
        vec![reply(
            200,
            json!({ "id": "sub_empty_items", "customer": "cus_b", "status": "active", "items": { "data": [] } }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_rep_1", "status": "active" })),
            reply(200, json!({ "id": "sub_met_rep_1", "status": "active" })),
        ],
    );
    mock.on(
        "DELETE /subscriptions/sub_empty_items",
        vec![
            refusal(500, "api_error", None, "cancel boom"),
            refusal(500, "api_error", None, "cancel boom"),
            refusal(500, "api_error", None, "cancel boom"),
        ],
    );
    let rep_out = stripe_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_empty_items",
            metered_subscription_id: None,
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 1,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: false,
        })
        .await?;
    assert_eq!(
        rep_out.subscription_ids_pending_cancellation,
        vec!["sub_empty_items".to_string()]
    );

    // 1d. extend_trial_to_date: past date, >730 days, trialing sub skipped + metered=None
    assert!(stripe_prov
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_ext",
            metered_subscription_id: None,
            trial_ends_at: now - ChronoDuration::days(1),
            now,
        })
        .await
        .is_err());
    assert!(stripe_prov
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_ext",
            metered_subscription_id: None,
            trial_ends_at: now + ChronoDuration::days(731),
            now,
        })
        .await
        .is_err());
    mock.on(
        "GET /subscriptions/sub_trial_only",
        vec![reply(
            200,
            json!({ "id": "sub_trial_only", "status": "trialing", "items": { "data": [] } }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_trial_only",
        vec![reply(
            200,
            json!({ "id": "sub_trial_only", "status": "trialing" }),
        )],
    );
    stripe_prov
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_trial_only",
            metered_subscription_id: None,
            trial_ends_at: now + ChronoDuration::days(10),
            now,
        })
        .await?;

    // 1e. update_customer_business_details: empty details/country, single-line details without country, empty details WITH country
    mock.on(
        "POST /customers/cus_empty",
        vec![
            reply(200, json!({ "id": "cus_empty" })),
            reply(200, json!({ "id": "cus_empty" })),
            reply(200, json!({ "id": "cus_empty" })),
        ],
    );
    stripe_prov
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_empty",
            business_details: "   ",
            country_code: None,
            finance_accounting_email: None,
            send_invoices_by_email: Some(false),
        })
        .await?;
    stripe_prov
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_empty",
            business_details: "OnlyLine1",
            country_code: None,
            finance_accounting_email: None,
            send_invoices_by_email: None,
        })
        .await?;
    stripe_prov
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_empty",
            business_details: "",
            country_code: Some("US"),
            finance_accounting_email: None,
            send_invoices_by_email: None,
        })
        .await?;

    // 1e2. change_plan_full: require_payment_method with empty payment methods -> error;
    //      incomplete flat sub with DELETE 200 OK + metered sub with earlier trial_end!
    mock.on(
        "GET /subscriptions/sub_req_pm",
        vec![reply(
            200,
            json!({ "id": "sub_req_pm", "customer": "cus_no_pm", "status": "active", "items": { "data": [] } }),
        )],
    );
    mock.on("GET /payment_methods", vec![list(json!([]), false)]);
    assert!(stripe_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_req_pm",
            metered_subscription_id: None,
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 1,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: true,
        })
        .await
        .is_err());

    let metered_earlier_trial = (now + ChronoDuration::days(2)).timestamp();
    mock.on(
        "GET /subscriptions/sub_inc_ok",
        vec![reply(
            200,
            json!({ "id": "sub_inc_ok", "customer": "cus_inc_ok", "status": "incomplete", "items": { "data": [] } }),
        )],
    );
    mock.on("GET /payment_methods", vec![list(json!([]), false)]);
    mock.on(
        "GET /subscriptions/sub_met_ext",
        vec![reply(
            200,
            json!({ "id": "sub_met_ext", "customer": "cus_inc_ok", "status": "trialing", "trial_end": metered_earlier_trial, "items": { "data": [] } }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![reply(
            200,
            json!({ "id": "sub_inc_new", "status": "trialing" }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_met_ext",
        vec![reply(
            200,
            json!({ "id": "sub_met_ext", "status": "trialing" }),
        )],
    );
    mock.on(
        "DELETE /subscriptions/sub_inc_ok",
        vec![reply(
            200,
            json!({ "id": "sub_inc_ok", "status": "canceled" }),
        )],
    );
    let inc_ok = stripe_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_inc_ok",
            metered_subscription_id: Some("sub_met_ext"),
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 1,
            is_yearly: false,
            end_trial_at: Some(now + ChronoDuration::days(10)),
            require_payment_method: false,
        })
        .await?;
    assert!(inc_ok.subscription_ids_pending_cancellation.is_empty());

    // 1f. EnterpriseBillingProvider::{change_plan_full, extend_trial_to_date} delegation
    let ent_prov = EnterpriseBillingProvider::new(
        stripe_prov.clone(),
        pool.clone(),
        Some(mailer.clone()),
        "https://oneuptime.test",
    );
    mock.on(
        "GET /subscriptions/sub_ent_t",
        vec![
            reply(
                200,
                json!({ "id": "sub_ent_t", "customer": "cus_b", "status": "trialing", "items": { "data": [{ "id": "si_et", "price": { "id": "plan_growth_m" } }] } }),
            ),
            reply(
                200,
                json!({ "id": "sub_ent_t", "status": "trialing", "items": { "data": [] } }),
            ),
        ],
    );
    mock.on(
        "POST /subscriptions/sub_ent_t",
        vec![
            reply(200, json!({ "id": "sub_ent_t", "status": "trialing" })),
            reply(200, json!({ "id": "sub_ent_t", "status": "trialing" })),
        ],
    );
    mock.on(
        "POST /subscriptions",
        vec![reply(
            200,
            json!({ "id": "sub_ent_m", "status": "trialing" }),
        )],
    );
    ent_prov
        .change_plan_full(ChangePlanRequest {
            project_id: &pid_str,
            subscription_id: "sub_ent_t",
            metered_subscription_id: None,
            server_metered_plans: &[],
            new_plan: growth,
            quantity: 1,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: false,
        })
        .await?;
    ent_prov
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_ent_t",
            metered_subscription_id: None,
            trial_ends_at: now + ChronoDuration::days(10),
            now,
        })
        .await?;

    // =========================================================================
    // 2. billing_hooks.rs edge branches (Debug, promo codes, businessDetails sync, unpaid, deleted_by)
    // =========================================================================
    let runtime_cell = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(stripe_prov.clone()),
        cache: Some(cache.clone()),
        semaphore: semaphore.clone(),
        plans: plans.clone(),
        ..BillingHookRuntime::default()
    }));
    assert!(
        format!("{:?}", ProjectBillingHooks::new(runtime_cell.clone()))
            .contains("ProjectBillingHooks")
    );
    assert!(
        format!("{:?}", StatusPageBillingHooks::new(runtime_cell.clone()))
            .contains("StatusPageBillingHooks")
    );
    assert!(format!(
        "{:?}",
        StatusPageSubscriberBillingHooks::new(runtime_cell.clone())
    )
    .contains("StatusPageSubscriberBillingHooks"));
    assert!(format!(
        "{:?}",
        TelemetryIngestionKeyBillingHooks::new(runtime_cell.clone())
    )
    .contains("TelemetryIngestionKeyBillingHooks"));

    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, runtime_cell.clone())?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let proj_table = find_table(PROJECT_TABLE).ok_or("Project")?;
    let sp_table = find_table(STATUS_PAGE_TABLE).ok_or("StatusPage")?;
    let sub_table = find_table(STATUS_PAGE_SUBSCRIBER_TABLE).ok_or("StatusPageSubscriber")?;
    let root = InteractionProps::root();

    // Non-existent project in StatusPage create hits load_project_plan_state None branch before DB FK
    let mut ghost_sp = PgRow::new();
    ghost_sp.insert("projectId".into(), json!(Uuid::new_v4().to_string()));
    ghost_sp.insert("name".into(), json!("Ghost"));
    ghost_sp.insert("slug".into(), json!("ghost"));
    assert!(svc
        .create(sp_table, ghost_sp, &root, Vec::new())
        .await
        .is_err());

    // Seed users, Reseller, ResellerPlan, PromoCodes
    let u_ok = Uuid::new_v4();
    let u_other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug, "isEmailVerified")
           VALUES ($1, 1, 'Buyer', 'promo-ok@w3f.test', 'promo-ok', true),
                  ($2, 1, 'Other', 'other@w3f.test', 'other-w3f', true)"#,
    )
    .bind(u_ok)
    .bind(u_other)
    .execute(&pool)
    .await?;
    let res_id = Uuid::new_v4();
    let rp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password)
           VALUES ($1, 1, 'res_cov', 'ResCov', 'Desc', 'u', 'p')"#,
    )
    .bind(res_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResellerPlan" (_id, version, "resellerId", "planId", name, "planType", description, "monitorLimit", "teamMemberLimit")
           VALUES ($1, 1, $2, 'rp_cov', 'RP Cov', 'Growth', 'Desc', 25, 4)"#,
    )
    .bind(rp_id)
    .bind(res_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "PromoCode" (_id, version, "promoCodeId", "resellerId", "resellerPlanId", "userEmail", "planType", "resellerLicenseId", "isPromoCodeUsed")
           VALUES ($1, 1, 'PROMO_OK', $4, $5, 'promo-ok@w3f.test', 'Growth', 'lic-cov-1', false),
                  ($2, 1, 'PROMO_USED', $4, $5, 'promo-ok@w3f.test', 'Growth', 'lic-cov-2', true),
                  ($3, 1, 'PROMO_PLAN', $4, $5, 'promo-ok@w3f.test', 'Scale', 'lic-cov-3', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(res_id)
    .bind(rp_id)
    .execute(&pool)
    .await?;

    let non_root_none = InteractionProps {
        is_master_admin: true,
        ..Default::default()
    };
    let non_root_wrong = InteractionProps {
        is_master_admin: true,
        user_id: Some(u_other.to_string()),
        ..Default::default()
    };
    let non_root_ok = InteractionProps {
        is_master_admin: true,
        user_id: Some(u_ok.to_string()),
        ..Default::default()
    };

    // Promo code belongs to another account (user_id=None AND wrong user_id)
    let mut p_row = PgRow::new();
    p_row.insert("name".into(), json!("P1"));
    p_row.insert("slug".into(), json!("p1-cov"));
    p_row.insert("paymentProviderPlanId".into(), json!("plan_growth_m"));
    p_row.insert("paymentProviderPromoCode".into(), json!("PROMO_OK"));
    assert!(matches!(
        svc.create(proj_table, p_row.clone(), &non_root_none, Vec::new())
            .await,
        Err(DbError::BadData(_))
    ));
    assert!(matches!(
        svc.create(proj_table, p_row.clone(), &non_root_wrong, Vec::new())
            .await,
        Err(DbError::BadData(_))
    ));
    // Already used promo code
    let mut p_used = p_row.clone();
    p_used.insert("paymentProviderPromoCode".into(), json!("PROMO_USED"));
    assert!(matches!(
        svc.create(proj_table, p_used, &non_root_ok, Vec::new())
            .await,
        Err(DbError::BadData(_))
    ));
    // Wrong planType promo code
    let mut p_wrong_plan = p_row.clone();
    p_wrong_plan.insert("paymentProviderPromoCode".into(), json!("PROMO_PLAN"));
    assert!(matches!(
        svc.create(proj_table, p_wrong_plan, &non_root_ok, Vec::new())
            .await,
        Err(DbError::BadData(_))
    ));
    // No promo code & unknown promo code
    let mut p_no_promo = PgRow::new();
    p_no_promo.insert("name".into(), json!("PNoPromo"));
    p_no_promo.insert("slug".into(), json!("p-no-promo"));
    let _ = svc
        .create(proj_table, p_no_promo, &non_root_ok, Vec::new())
        .await?;
    let mut p_unk_promo = PgRow::new();
    p_unk_promo.insert("name".into(), json!("PUnkPromo"));
    p_unk_promo.insert("slug".into(), json!("p-unk-promo"));
    p_unk_promo.insert("paymentProviderPromoCode".into(), json!("NOT_IN_TABLE"));
    let _ = svc
        .create(proj_table, p_unk_promo, &non_root_ok, Vec::new())
        .await?;
    // Valid reseller promo code -> succeeds, sets limits & reseller columns, redeems PromoCode!
    let created_res_proj = svc
        .create(proj_table, p_row, &non_root_ok, Vec::new())
        .await?
        .record;
    let res_proj_id = Uuid::parse_str(created_res_proj["_id"].as_str().ok_or("res proj id")?)?;

    // Project update touching businessDetails: Stripe 200 AND Stripe 500 error AND provider=None
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderCustomerId" = 'cus_bd', "paymentProviderSubscriptionStatus" = 'past_due' WHERE _id = $1"#)
        .bind(res_proj_id)
        .execute(&pool)
        .await?;
    mock.on(
        "POST /customers/cus_bd",
        vec![
            reply(200, json!({ "id": "cus_bd" })),
            refusal(500, "api_error", None, "sync fail"),
            refusal(500, "api_error", None, "sync fail"),
            refusal(500, "api_error", None, "sync fail"),
        ],
    );
    let mut pq = Map::new();
    pq.insert("_id".into(), json!(res_proj_id.to_string()));
    let mut bd_upd = Map::new();
    bd_upd.insert("businessDetails".into(), json!("Acme LLC"));
    svc.update_by(
        proj_table,
        UpdateBy::new(pq.clone(), bd_upd.clone(), root.clone()),
    )
    .await?;
    svc.update_by(
        proj_table,
        UpdateBy::new(pq.clone(), bd_upd.clone(), root.clone()),
    )
    .await?;

    // Unpaid StatusPage & StatusPageSubscriber refusals
    let mut unpaid_sp = PgRow::new();
    unpaid_sp.insert("projectId".into(), json!(res_proj_id.to_string()));
    unpaid_sp.insert("name".into(), json!("UnpaidSP"));
    unpaid_sp.insert("slug".into(), json!("unpaid-sp"));
    assert!(matches!(
        svc.create(sp_table, unpaid_sp, &root, Vec::new()).await,
        Err(DbError::BadData(_))
    ));
    let mut unpaid_sub = PgRow::new();
    unpaid_sub.insert("projectId".into(), json!(res_proj_id.to_string()));
    unpaid_sub.insert("statusPageId".into(), json!(Uuid::new_v4().to_string()));
    unpaid_sub.insert("subscriberEmail".into(), json!("u@sub.test"));
    assert!(matches!(
        svc.create(sub_table, unpaid_sub, &root, Vec::new()).await,
        Err(DbError::BadData(_))
    ));

    // Project delete with non-root user_id set (covers deleted_by Uuid parse)
    let mut root_with_uid = root.clone();
    root_with_uid.user_id = Some(u_ok.to_string());
    svc.delete_by(proj_table, DeleteBy::new(pq.clone(), root_with_uid))
        .await?;
    // Update with provider=None
    runtime_cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: None,
        cache: None,
        semaphore: semaphore.clone(),
        plans: plans.clone(),
        ..BillingHookRuntime::default()
    });
    svc.update_by(proj_table, UpdateBy::new(pq, bd_upd, root.clone()))
        .await?;

    // =========================================================================
    // 3. pg_billing.rs edge branches (isolation, spend alerts/spikes/dedup, repair, plan change, trial, downgrade ApiKey, Slack, AI recharge, reseller actions)
    // =========================================================================
    // 3a. evaluate_telemetry_spend_alert: negative/NaN, prior month, multi-signal, 3x spike across 4 baseline days
    let d0 = (now - ChronoDuration::days(4))
        .format("%Y-%m-%d")
        .to_string();
    let d1 = (now - ChronoDuration::days(3))
        .format("%Y-%m-%d")
        .to_string();
    let d2 = (now - ChronoDuration::days(2))
        .format("%Y-%m-%d")
        .to_string();
    let d3 = (now - ChronoDuration::days(1))
        .format("%Y-%m-%d")
        .to_string();
    let d_today = now.format("%Y-%m-%d").to_string();
    let prior_month = (now - ChronoDuration::days(45))
        .format("%Y-%m-%d")
        .to_string();
    let spike_eval = evaluate_telemetry_spend_alert(
        &[
            TelemetrySpendRow {
                utc_day: d0.clone(),
                product_type: "Logs".into(),
                total_cost_in_usd: -1.0,
            },
            TelemetrySpendRow {
                utc_day: prior_month,
                product_type: "Logs".into(),
                total_cost_in_usd: 10.0,
            },
            TelemetrySpendRow {
                utc_day: d0.clone(),
                product_type: "Logs".into(),
                total_cost_in_usd: 15.0,
            },
            TelemetrySpendRow {
                utc_day: d1.clone(),
                product_type: "Metrics".into(),
                total_cost_in_usd: 15.0,
            },
            TelemetrySpendRow {
                utc_day: d2.clone(),
                product_type: "Logs".into(),
                total_cost_in_usd: 15.0,
            },
            TelemetrySpendRow {
                utc_day: d3.clone(),
                product_type: "Traces".into(),
                total_cost_in_usd: 15.0,
            },
            TelemetrySpendRow {
                utc_day: d_today.clone(),
                product_type: "Logs".into(),
                total_cost_in_usd: 120.0,
            },
        ],
        now,
    );
    assert!(spike_eval.spike.is_some());
    assert_eq!(spike_eval.top_signal.as_deref(), Some("Logs"));

    // 3b. send_telemetry_spend_alerts_for_project: missing project, financeAccountingEmail, spike + milestone + dedup cache hit
    assert_eq!(
        store
            .send_telemetry_spend_alerts_for_project(
                Uuid::new_v4(),
                mailer.as_ref(),
                Some(cache.as_ref()),
                "https://oneuptime.test",
                now
            )
            .await?,
        0
    );
    let sp_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "paymentProviderPlanId",
            "paymentProviderCustomerId", "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
            "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt",
            "financeAccountingEmail", "trialEndsAt", "meteredBillingStartsAt",
            "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'SpikeCo', 'spikeco', 'Growth', 'plan_growth_m',
                   'cus_spike', 'sub_spike', 'sub_spike_met', 'canceled', 'canceled',
                   true, NOW(), 'fin@spike.test, promo-ok@w3f.test', $2,
                   NOW() - INTERVAL '2 days', 0)"#,
    )
    .bind(sp_proj)
    .bind(now - ChronoDuration::hours(1))
    .execute(&pool)
    .await?;
    let sp_owners = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'sp-own')"#)
        .bind(sp_owners).bind(sp_proj).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission) VALUES ($1, 1, $2, $3, 'ProjectOwner')"#)
        .bind(Uuid::new_v4()).bind(sp_proj).bind(sp_owners).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(sp_proj).bind(sp_owners).bind(u_ok).execute(&pool).await?;
    for (day, gb) in [
        (&d0, 150.0),
        (&d1, 150.0),
        (&d2, 150.0),
        (&d3, 150.0),
        (&d_today, 1200.0),
    ] {
        store
            .stage_telemetry_usage_row(
                sp_proj,
                Uuid::new_v4(),
                None,
                day,
                ProductType::Logs,
                15,
                gb,
                true,
            )
            .await?;
    }
    let first_sent = store
        .send_telemetry_spend_alerts_for_project(
            sp_proj,
            mailer.as_ref(),
            Some(cache.as_ref()),
            "https://oneuptime.test",
            now,
        )
        .await?;
    assert!(first_sent >= 2);
    // Second call hits Valkey dedup cache!
    assert_eq!(
        store
            .send_telemetry_spend_alerts_for_project(
                sp_proj,
                mailer.as_ref(),
                Some(cache.as_ref()),
                "https://oneuptime.test",
                now
            )
            .await?,
        0
    );
    // Spike-only project (<$50 MTD so milestone_usd == None) with cache == None!
    let sp_nomile = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "paymentProviderPlanId",
            "paymentProviderCustomerId", "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'SpikeOnly', 'spikeonly', 'Growth', 'unknown_plan_x',
                   'cus_nomile', 'sub_nomile', 'canceled')"#,
    )
    .bind(sp_nomile)
    .execute(&pool)
    .await?;
    let nm_owners = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'nm-own')"#)
        .bind(nm_owners).bind(sp_nomile).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission) VALUES ($1, 1, $2, $3, 'ProjectOwner')"#)
        .bind(Uuid::new_v4()).bind(sp_nomile).bind(nm_owners).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(sp_nomile).bind(nm_owners).bind(u_ok).execute(&pool).await?;
    for (day, gb) in [(&d1, 20.0), (&d2, 20.0), (&d3, 20.0), (&d_today, 300.0)] {
        store
            .stage_telemetry_usage_row(
                sp_nomile,
                Uuid::new_v4(),
                None,
                day,
                ProductType::Logs,
                15,
                gb,
                true,
            )
            .await?;
    }
    assert_eq!(
        store
            .send_telemetry_spend_alerts_for_project(
                sp_nomile,
                mailer.as_ref(),
                None,
                "https://oneuptime.test",
                now
            )
            .await?,
        1
    );

    // 3c. refresh_subscription_status_with_plans: unknown plan_id skipped, NULL plan_id skipped, stored_seats=None + reactiveSubscription fails!
    mock.on("GET /subscriptions/sub_nomile", vec![
        reply(200, json!({ "id": "sub_nomile", "customer": "cus_nomile", "status": "canceled", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_nomile", "customer": "cus_nomile", "status": "canceled", "items": { "data": [] } })),
    ]);
    mock.on(
        "GET /invoices",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    store
        .refresh_subscription_status_with_plans(
            sp_nomile,
            stripe_prov.as_ref(),
            &plans,
            &billing_settings,
            &semaphore,
            now,
        )
        .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderPlanId" = NULL, "paymentProviderSubscriptionStatus" = 'canceled' WHERE _id = $1"#,
    )
    .bind(sp_nomile)
    .execute(&pool)
    .await?;
    store
        .refresh_subscription_status_with_plans(
            sp_nomile,
            stripe_prov.as_ref(),
            &plans,
            &billing_settings,
            &semaphore,
            now,
        )
        .await?;
    mock.on("GET /subscriptions/sub_spike", vec![
        reply(200, json!({ "id": "sub_spike", "customer": "cus_spike", "status": "canceled", "items": { "data": [] } })),
        refusal(500, "api_error", None, "boom"),
        refusal(500, "api_error", None, "boom"),
        refusal(500, "api_error", None, "boom"),
    ]);
    mock.on("GET /subscriptions/sub_spike_met", vec![
        reply(200, json!({ "id": "sub_spike_met", "customer": "cus_spike", "status": "canceled", "items": { "data": [] } })),
    ]);
    store
        .refresh_subscription_status_with_plans(
            sp_proj,
            stripe_prov.as_ref(),
            &plans,
            &billing_settings,
            &semaphore,
            now,
        )
        .await?;

    // 3d. check_subscription_statuses_with_pass per-project error isolation (customer_id=None, get_invoices err, get_subscription_status err)
    let iso_p1 = Uuid::new_v4();
    let iso_p2 = Uuid::new_v4();
    let iso_p3 = Uuid::new_v4();
    let iso_p4 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId", "paymentProviderCustomerId", "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Iso1', 'iso1', '   ', 'cus_iso1', 'sub_iso1', 'active'),
                  ($2, 1, 'Iso2', 'iso2', 'plan_growth_m', 'cus_iso2', 'sub_iso2', 'active'),
                  ($3, 1, 'Iso3', 'iso3', 'plan_growth_m', 'cus_iso3', 'sub_iso3', 'active'),
                  ($4, 1, 'Iso4', 'iso4', '   ', NULL, 'sub_iso4', 'active')"#,
    )
    .bind(iso_p1).bind(iso_p2).bind(iso_p3).bind(iso_p4)
    .execute(&pool)
    .await?;
    // Populate missing plan names skips whitespace-only planId on Iso1!
    let _ = store.populate_missing_plan_names_with_plans(&plans).await?;
    mock.on(
        "GET /subscriptions",
        vec![list(
            json!([
                { "id": "sub_iso1", "status": "unpaid" },
                { "id": "sub_iso2", "status": "unpaid" },
                { "id": "sub_iso3", "status": "active" },
                { "id": "sub_iso4", "status": "unpaid" }
            ]),
            false,
        )],
    );
    mock.on(
        "GET /subscriptions/sub_iso1",
        vec![refusal(400, "invalid_request_error", None, "status err")],
    );
    mock.on(
        "GET /invoices",
        vec![
            list(json!([{ "id": "in_iso1", "status": "open" }]), false),
            refusal(500, "api_error", None, "inv err"),
            refusal(500, "api_error", None, "inv err"),
            refusal(500, "api_error", None, "inv err"),
        ],
    );
    let _ = store
        .check_subscription_statuses_with_pass(Some(stripe_prov.as_ref()), None, now, true)
        .await?;

    // 3e. reconcile_drifted_seats per-project error isolation
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderSubscriptionSeats" = 99 WHERE _id = $1"#)
        .bind(iso_p2)
        .execute(&pool)
        .await?;
    mock.on(
        "GET /subscriptions/sub_iso2",
        vec![
            refusal(500, "api_error", None, "seat err"),
            refusal(500, "api_error", None, "seat err"),
            refusal(500, "api_error", None, "seat err"),
        ],
    );
    let _ = store
        .reconcile_drifted_seats(Some(stripe_prov.as_ref()), &plans, &semaphore)
        .await?;

    // 3f. report_telemetry_metered_plan_with_alerts: pre-cutoff waiver, claimed.is_empty() trigger, provider error isolation
    // First test pre-cutoff waiver + Stripe error isolation on sp_proj
    sqlx::query(r#"UPDATE "TelemetryUsageBilling" SET "createdAt" = $2 WHERE "projectId" = $1"#)
        .bind(sp_proj)
        .bind(now - ChronoDuration::hours(2))
        .execute(&pool)
        .await?;
    store
        .stage_telemetry_usage_row(
            sp_proj,
            Uuid::new_v4(),
            None,
            &d_today,
            ProductType::Logs,
            15,
            200.0,
            true,
        )
        .await?;
    mock.on(
        "GET /payment_methods",
        vec![
            list(
                json!([{ "id": "pm_sp", "type": "card", "card": { "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(
                json!([{ "id": "pm_sp", "type": "card", "card": { "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_spike_met",
        vec![
            refusal(500, "api_error", None, "met err"),
            refusal(500, "api_error", None, "met err"),
            refusal(500, "api_error", None, "met err"),
            refusal(500, "api_error", None, "mon err"),
            refusal(500, "api_error", None, "mon err"),
            refusal(500, "api_error", None, "mon err"),
        ],
    );
    let _ = store
        .report_telemetry_metered_plan_with_alerts(
            &billing_service,
            &payg,
            None,
            &semaphore,
            None,
            "",
            now,
            true,
        )
        .await?;

    // Trigger returning NULL on TelemetryUsageBilling UPDATE -> covers `claimed.is_empty()`!
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION skip_tub_claim() RETURNS trigger AS $$ BEGIN RETURN NULL; END; $$ LANGUAGE plpgsql;"#,
    ).execute(&pool).await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_skip_tub_claim BEFORE UPDATE ON "TelemetryUsageBilling" FOR EACH ROW EXECUTE FUNCTION skip_tub_claim();"#,
    ).execute(&pool).await?;
    let _ = store
        .report_telemetry_metered_plan_with_alerts(
            &billing_service,
            &payg,
            None,
            &semaphore,
            None,
            "",
            now,
            true,
        )
        .await?;
    sqlx::query(r#"DROP TRIGGER trg_skip_tub_claim ON "TelemetryUsageBilling""#)
        .execute(&pool)
        .await?;

    // 3g. repair_projects_missing_stripe_customer: disabled billing, whitespace planId, unknown planId, create_customer err, subscribe_to_plan err
    let disabled_svc = BillingService::new(BillingSettings::default(), None);
    assert_eq!(
        store
            .repair_projects_missing_stripe_customer(&disabled_svc, &plans, &billing_settings)
            .await?,
        0
    );
    let rep_p_unk = Uuid::new_v4();
    let rep_p_cerr = Uuid::new_v4();
    let rep_p_serr = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId")
           VALUES ($1, 1, 'RepUnk', 'rep-unk', 'unknown_plan_id'),
                  ($2, 1, 'RepCErr', 'rep-cerr', 'plan_growth_m'),
                  ($3, 1, 'RepSErr', 'rep-serr', 'plan_growth_m')"#,
    )
    .bind(rep_p_unk)
    .bind(rep_p_cerr)
    .bind(rep_p_serr)
    .execute(&pool)
    .await?;
    mock.on(
        "POST /customers",
        vec![
            refusal(500, "api_error", None, "cust err"),
            refusal(500, "api_error", None, "cust err"),
            refusal(500, "api_error", None, "cust err"),
            reply(200, json!({ "id": "cus_rep_serr" })),
        ],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            refusal(500, "api_error", None, "sub err"),
            refusal(500, "api_error", None, "sub err"),
            refusal(500, "api_error", None, "sub err"),
        ],
    );
    let _ = store
        .repair_projects_missing_stripe_customer(&billing_service, &plans, &billing_settings)
        .await?;

    // 3h. extend_project_trial of a project that is gone, and of one without a subscription.
    assert!(store
        .extend_project_trial(
            Uuid::new_v4(),
            now + ChronoDuration::days(10),
            stripe_prov.as_ref(),
            now
        )
        .await
        .is_err());
    assert!(store
        .extend_project_trial(
            rep_p_unk,
            now + ChronoDuration::days(10),
            stripe_prov.as_ref(),
            now
        )
        .await
        .is_err());

    // 3i. recharge_ai_balance edge branches: invalid amount, missing project, missing customer_id, marketplace project, lock timeout
    let recharger = PgNotificationRechargeService::new(
        store.clone(),
        semaphore.clone(),
        Some(mailer.clone()),
        "https://oneuptime.test",
    )
    .with_lock_acquire_timeout(Duration::from_millis(20));
    assert!(recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: sp_proj,
                amount_in_usd: 0.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            &ent_prov
        )
        .await
        .is_err());
    assert!(recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: Uuid::new_v4(),
                amount_in_usd: 20.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            &ent_prov
        )
        .await
        .is_err());
    assert!(recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: rep_p_unk,
                amount_in_usd: 20.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            &ent_prov
        )
        .await
        .is_err());
    let mp_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace", "aiCurrentBalanceInUSDCents")
           VALUES ($1, 1, 'MpAi', 'mp-ai', 'AWS', 0)"#,
    )
    .bind(mp_proj).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription" (_id, version, marketplace, "externalSubscriptionId", "projectId", status)
           VALUES ($1, 1, 'aws', 'aws-ai-sub', $2, 'active')"#,
    )
    .bind(Uuid::new_v4()).bind(mp_proj).execute(&pool).await?;
    let mp_bal = recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: mp_proj,
                amount_in_usd: 25.0,
                is_automatic: true,
                send_owner_confirmation_email: false,
            },
            &ent_prov,
        )
        .await?;
    assert_eq!(mp_bal, 2500);
    let held_ai = semaphore
        .lock(LockRequest {
            namespace: ou_ee::billing::NOTIFICATION_RECHARGE_LOCK_NAMESPACE.into(),
            key: format!("ai-{mp_proj}"),
            lock_timeout: Some(Duration::from_secs(10)),
            acquire_timeout: Some(Duration::from_secs(1)),
            ..LockRequest::default()
        })
        .await?;
    assert!(recharger
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id: mp_proj,
                amount_in_usd: 20.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            &ent_prov
        )
        .await
        .is_err());
    let _ = semaphore.release(&held_ai).await;

    // 3j. POST /reseller-plan/action/{reseller_id}: ALL auth, validation, error, enhance_tier, reduce_tier, refund, unknown action, closed pool branches!
    let ids = Identities::new();
    let signing_key = TokenSigningKey::from_encryption_secret(Some("reseller-cov-signing-key-01"));
    let cov_reseller_tok = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "res_cov".to_string(),
        },
        3600,
        None,
    )?;
    let cov_reseller_hdr = format!("Bearer {cov_reseller_tok}");
    let wrong_reseller_tok = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "wrong_reseller".to_string(),
        },
        3600,
        None,
    )?;
    let wrong_reseller_hdr = format!("Bearer {wrong_reseller_tok}");
    let billing_state = Arc::new(
        PgBillingApiState::new(true, "whsec_t", Some(stripe_prov.clone()), store.clone())
            .with_plans(plans.clone())
            .with_token_signing_key(signing_key.clone()),
    );
    let router = build_pg_billing_router(billing_state, ids.auth());
    // Missing, non-Bearer, empty Bearer, or invalid token -> 401
    for bad_hdrs in [
        vec![],
        vec![("authorization", "Basic dXNlcjpwYXNz")],
        vec![("authorization", "Bearer   ")],
        vec![("authorization", "Bearer not-a-jwt")],
    ] {
        assert_eq!(
            send_json(
                &router,
                "POST",
                "/reseller-plan/action/res_cov",
                &bad_hdrs,
                Some(json!({}))
            )
            .await?
            .0,
            StatusCode::UNAUTHORIZED
        );
    }
    // Mismatched reseller token -> 403
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", wrong_reseller_hdr.as_str())],
            Some(json!({}))
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    // Missing action / plan_id / uuid / unknown plan / wrong reseller / invalid email / unknown action
    for payload in [
        json!({ "plan_id": "rp_cov", "uuid": "l1" }),
        json!({ "action": "activate", "uuid": "l1" }),
        json!({ "action": "activate", "plan_id": "rp_cov" }),
        json!({ "action": "activate", "plan_id": "nope", "uuid": "l1" }),
        json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "bad" }),
        json!({ "action": "weird", "plan_id": "rp_cov", "uuid": "l1" }),
    ] {
        assert_eq!(
            send_json(
                &router,
                "POST",
                "/reseller-plan/action/res_cov",
                &[("authorization", cov_reseller_hdr.as_str())],
                Some(payload)
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    // Authenticated as wrong_reseller requesting a plan owned by res_cov -> 400
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/wrong_reseller",
            &[("authorization", wrong_reseller_hdr.as_str())],
            Some(json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "a@b.test" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Stripe coupon failure
    mock.on(
        "POST /coupons",
        vec![
            refusal(500, "api_error", None, "coupon err"),
            refusal(500, "api_error", None, "coupon err"),
            refusal(500, "api_error", None, "coupon err"),
        ],
    );
    assert!(send_json(
        &router,
        "POST",
        "/reseller-plan/action/res_cov",
        &[("authorization", cov_reseller_hdr.as_str())],
        Some(json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "a@b.test" }))
    )
    .await?
    .0
    .is_server_error());
    // enhance_tier not found -> 400; then seed Project with resellerLicenseId -> enhance_tier 200, reduce_tier 200, refund 200!
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "enhance_tier", "plan_id": "rp_cov", "uuid": "lic-miss" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let res_target = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "resellerId", "resellerPlanId", "resellerLicenseId")
           VALUES ($1, 1, 'ResTarget', 'res-target', $2, $3, 'lic-live-1')"#,
    )
    .bind(res_target).bind(res_id).bind(rp_id).execute(&pool).await?;
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "enhance_tier", "plan_id": "rp_cov", "uuid": "lic-live-1" }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "reduce_tier", "plan_id": "rp_cov", "uuid": "lic-live-1" }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "refund", "plan_id": "rp_cov", "uuid": "lic-live-1" }))
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Billing disabled -> 400; billing enabled without Stripe provider -> 400; closed pool -> 500
    let billing_disabled_router = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(false, "whsec_t", None, store.clone())
                .with_token_signing_key(signing_key.clone()),
        ),
        ids.auth(),
    );
    assert_eq!(
        send_json(
            &billing_disabled_router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "a@b.test" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let no_prov_router = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(true, "whsec_t", None, store.clone())
                .with_token_signing_key(signing_key.clone()),
        ),
        ids.auth(),
    );
    assert_eq!(
        send_json(
            &no_prov_router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "a@b.test" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let closed = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    closed.close().await;
    let closed_router = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(true, "whsec_t", None, Arc::new(PgBillingStore::new(closed)))
                .with_token_signing_key(signing_key),
        ),
        ids.auth(),
    );
    assert_eq!(
        send_json(
            &closed_router,
            "POST",
            "/reseller-plan/action/res_cov",
            &[("authorization", cov_reseller_hdr.as_str())],
            Some(json!({ "action": "activate", "plan_id": "rp_cov", "uuid": "l1", "activation_email": "a@b.test" }))
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // =========================================================================
    // 4. pg_scim.rs edge branches (userLimit, hosted InviteMember, existing User dup, 23505/40001 trigger,
    //    count > 1 on Owners, exists.is_some() on ensure_team_membership, Groups with deleted member,
    //    taken email PATCH, DELETE default+Unassigned teams, StatusPage requireSso + PATCH emails + invalid email + unknown scim_id)
    // =========================================================================
    let scim_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug, "planName", "seatLimit")
           VALUES ($1, 1, 'ScimEdge', 'scim-edge', 'Scale', 0)"#,
    )
    .bind(scim_proj)
    .execute(&pool)
    .await?;
    let t_owners = Uuid::new_v4();
    let t_def = Uuid::new_v4();
    let t_unassigned = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug, "shouldHaveAtLeastOneMember")
           VALUES ($1, 1, $4, 'Owners', 'se-own', true),
                  ($2, 1, $4, 'Devs', 'se-dev', false),
                  ($3, 1, $4, 'Unassigned', 'se-un', false)"#,
    )
    .bind(t_owners)
    .bind(t_def)
    .bind(t_unassigned)
    .bind(scim_proj)
    .execute(&pool)
    .await?;
    let scim_conn_id = Uuid::new_v4();
    let scim_tok = "scim-edge-tok";
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" (_id, version, "projectId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups")
           VALUES ($1, 1, $2, 'EdgeSCIM', $3, true, true, false)"#,
    )
    .bind(scim_conn_id).bind(scim_proj).bind(hash_scim_bearer_token(scim_tok, "s")).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ProjectScimTeam" ("projectScimId", "teamId") VALUES ($1, $2), ($1, $3)"#,
    )
    .bind(scim_conn_id)
    .bind(t_owners)
    .bind(t_def)
    .execute(&pool)
    .await?;

    let sp_sso_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (_id, version, "projectId", name, slug, "requireSsoForLogin")
           VALUES ($1, 1, $2, 'SSO SP', 'sso-sp-edge', true)"#,
    )
    .bind(sp_sso_id)
    .bind(scim_proj)
    .execute(&pool)
    .await?;
    let sp_scim_sso_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSCIM" (_id, version, "projectId", "statusPageId", name, "bearerToken", "autoProvisionUsers", "autoDeprovisionUsers")
           VALUES ($1, 1, $2, $3, 'SP Edge', $4, true, true)"#,
    )
    .bind(sp_scim_sso_id).bind(scim_proj).bind(sp_sso_id).bind(hash_scim_bearer_token(scim_tok, "s")).execute(&pool).await?;

    // 4a. Self-hosted with tight license userLimit=1 -> refuses creating new User!
    let tight_lic = make_license_provider(Some(1))?;
    let sh_store = Arc::new(scim_store(&pool, false)?.with_encryption_secrets("s".into(), None));
    let sh_app = build_pg_scim_identity_router(Arc::new(PgScimApiState {
        license: tight_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("secret")),
        public_url: "https://oneuptime.test".into(),
        store: sh_store,
    }));
    let edge_auth = format!("Bearer {scim_tok}");
    assert_eq!(
        send_json(
            &sh_app,
            "POST",
            &format!("/scim/v2/{scim_conn_id}/Users"),
            &[("authorization", &edge_auth)],
            Some(json!({ "userName": "over-lic@edge.test" }))
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Unknown StatusPageSCIM id -> 401
    assert_eq!(
        send_json(
            &sh_app,
            "GET",
            &format!("/status-page-scim/v2/{}/Users", Uuid::new_v4()),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // 4b. Hosted (is_billing_enabled=true) with mailer -> sends InviteMember.hbs!
    let hosted_lic = make_license_provider(None)?;
    let hosted_store = Arc::new(
        scim_store(&pool, true)?
            .with_encryption_secrets("s".into(), None)
            .with_mailer(mailer.clone(), "https://oneuptime.test".into()),
    );
    let hosted_app = build_pg_scim_identity_router(Arc::new(PgScimApiState {
        license: hosted_lic,
        token_signing_key: TokenSigningKey::from_encryption_secret(Some("secret")),
        public_url: "https://oneuptime.test".into(),
        store: hosted_store,
    }));
    // Link existing User (`u_ok` = promo-ok@w3f.test) -> succeeds + sends InviteMember.hbs!
    let (st, _, linked_u) = send_json(
        &hosted_app,
        "POST",
        &format!("/scim/v2/{scim_conn_id}/Users"),
        &[("authorization", &edge_auth)],
        Some(json!({ "userName": "alias-ok", "emails": [{ "value": "promo-ok@w3f.test", "primary": true }], "active": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    // The invitation goes out from the membership's own create, as every invitation does: the
    // server's email log names it (no mail server here, so it is logged as not sent).
    let invitations: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "EmailLog"
           WHERE "projectId" = $1 AND "userId" = $2 AND "templateType" = 'InviteMember.hbs'
             AND lower("toEmail") = 'promo-ok@w3f.test'"#,
    )
    .bind(scim_proj)
    .bind(u_ok)
    .fetch_one(&pool)
    .await?;
    assert_eq!(invitations, 1);
    let linked_uid = linked_u["id"].as_str().ok_or("linked uid")?.to_string();

    // Duplicate by existing User with DIFFERENT userName -> 409 Conflict!
    assert_eq!(
        send_json(
            &hosted_app,
            "POST",
            &format!("/scim/v2/{scim_conn_id}/Users"),
            &[("authorization", &edge_auth)],
            Some(json!({ "userName": "alias-ok-2", "emails": [{ "value": "promo-ok@w3f.test", "primary": true }] })),
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );

    // Create 2nd user so Owners team has 2 members (`count > 1`)
    let (st, _, u2_json) = send_json(
        &hosted_app,
        "POST",
        &format!("/scim/v2/{scim_conn_id}/Users"),
        &[("authorization", &edge_auth)],
        Some(json!({ "userName": "member2@edge.test", "active": true })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let u2_id = u2_json["id"].as_str().ok_or("u2 id")?.to_string();

    // PATCH active: true on user already in default teams -> covers `exists.is_some()`!
    assert_eq!(
        send_json(
            &hosted_app,
            "PATCH",
            &format!("/scim/v2/{scim_conn_id}/Users/{u2_id}"),
            &[("authorization", &edge_auth)],
            Some(json!({
                "Operations": [
                    { "op": "replace", "path": "active", "value": true }
                ]
            })),
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Accept u2's invitation so `may_change_user_name` is true for `scim_proj`!
    sqlx::query(
        r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = true WHERE "projectId" = $1 AND "userId" = $2"#,
    )
    .bind(scim_proj)
    .bind(Uuid::parse_str(&u2_id)?)
    .execute(&pool)
    .await?;
    // On self-hosted (`is_billing_enabled = false`), PATCH email to taken email (`promo-ok@w3f.test`) -> covers `taken == true`!
    // Then PATCH userName to non-email handle with no emails -> covers `next_email == None`!
    assert_eq!(
        send_json(
            &sh_app,
            "PATCH",
            &format!("/scim/v2/{scim_conn_id}/Users/{u2_id}"),
            &[("authorization", &edge_auth)],
            Some(json!({
                "Operations": [
                    { "op": "replace", "path": "userName", "value": "promo-ok@w3f.test" }
                ]
            })),
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &sh_app,
            "PATCH",
            &format!("/scim/v2/{scim_conn_id}/Users/{u2_id}"),
            &[("authorization", &edge_auth)],
            Some(json!({
                "Operations": [
                    { "op": "replace", "path": "userName", "value": "noemailhandle" },
                    { "op": "remove", "path": "emails" }
                ]
            })),
        )
        .await?
        .0,
        StatusCode::OK
    );

    // ProjectSCIMUser row with userName = NULL -> covers fallback `unwrap_or_else(|| email.clone())` in list & get!
    let null_un_uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'nullun@edge.test', 'nullun-edge')"#,
    )
    .bind(null_un_uid).execute(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIMUser" (_id, version, "projectId", "projectScimId", "userId", "userName")
           VALUES ($1, 1, $2, $3, $4, NULL)"#,
    )
    .bind(Uuid::new_v4()).bind(scim_proj).bind(scim_conn_id).bind(null_un_uid).execute(&pool).await?;
    assert_eq!(
        send_json(
            &hosted_app,
            "GET",
            &format!("/scim/v2/{scim_conn_id}/Users"),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &hosted_app,
            "GET",
            &format!("/scim/v2/{scim_conn_id}/Users/{null_un_uid}"),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Mark t_def as SCIM-linked and add a soft-deleted User to t_def so GET /Groups covers missing display name!
    sqlx::query(r#"UPDATE "Team" SET "scimGroupLinkedAt" = NOW() WHERE _id = $1"#)
        .bind(t_def)
        .execute(&pool)
        .await?;
    let ghost_uid = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug, "deletedAt") VALUES ($1, 1, 'g@edge.test', 'g-edge', NOW())"#)
        .bind(ghost_uid).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(scim_proj).bind(t_def).bind(ghost_uid).execute(&pool).await?;
    let (st, _, _) = send_json(
        &hosted_app,
        "GET",
        &format!("/scim/v2/{scim_conn_id}/Groups"),
        &[("authorization", &edge_auth)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Add u2 to Unassigned team then DELETE u2 -> covers `delete_project_user` removing default_teams (with Owners count > 1) AND Unassigned!
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(scim_proj).bind(t_unassigned).bind(Uuid::parse_str(&u2_id)?).execute(&pool).await?;
    // u2 is the only Owner who accepted (the linked account's invitation still waits): Owners
    // must keep somebody, so deleting u2 is refused whole (Node's ONE_MEMBER_REQUIRED) ...
    assert_eq!(
        send_json(
            &hosted_app,
            "DELETE",
            &format!("/scim/v2/{scim_conn_id}/Users/{u2_id}"),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // ... until another Owner has accepted.
    let keeper = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'keeper@edge.test', 'keeper-edge')"#)
        .bind(keeper).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4()).bind(scim_proj).bind(t_owners).bind(keeper).execute(&pool).await?;
    assert_eq!(
        send_json(
            &hosted_app,
            "DELETE",
            &format!("/scim/v2/{scim_conn_id}/Users/{u2_id}"),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );
    // Soft-delete Unassigned team then DELETE linked_uid -> covers `unassigned_team == None`!
    sqlx::query(r#"UPDATE "Team" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(t_unassigned)
        .execute(&pool)
        .await?;
    assert_eq!(
        send_json(
            &hosted_app,
            "DELETE",
            &format!("/scim/v2/{scim_conn_id}/Users/{linked_uid}"),
            &[("authorization", &edge_auth)],
            None
        )
        .await?
        .0,
        StatusCode::NO_CONTENT
    );

    // Trigger raising 23505 and 40001 on ProjectSCIMUser INSERT -> covers concurrent race + DB error arms!
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION sim_scim_race() RETURNS trigger AS $$
           BEGIN
             IF NEW."userName" = 'race-23505@edge.test' THEN
               RAISE EXCEPTION 'dup' USING ERRCODE = '23505';
             ELSIF NEW."userName" = 'race-err@edge.test' THEN
               RAISE EXCEPTION 'ser' USING ERRCODE = '40001';
             END IF;
             RETURN NEW;
           END;
           $$ LANGUAGE plpgsql;"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_sim_scim_race BEFORE INSERT ON "ProjectSCIMUser" FOR EACH ROW EXECUTE FUNCTION sim_scim_race();"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        send_json(
            &hosted_app,
            "POST",
            &format!("/scim/v2/{scim_conn_id}/Users"),
            &[("authorization", &edge_auth)],
            Some(json!({ "userName": "race-23505@edge.test" }))
        )
        .await?
        .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        send_json(
            &hosted_app,
            "POST",
            &format!("/scim/v2/{scim_conn_id}/Users"),
            &[("authorization", &edge_auth)],
            Some(json!({ "userName": "race-err@edge.test" }))
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    sqlx::query(r#"DROP TRIGGER trg_sim_scim_race ON "ProjectSCIMUser""#)
        .execute(&pool)
        .await?;

    // StatusPage SCIM with requireSsoForLogin=true (skips welcome email) + PATCH emails + PATCH invalid email!
    let (st, _, sp_sso_u) = send_json(
        &hosted_app,
        "POST",
        &format!("/status-page-scim/v2/{sp_scim_sso_id}/Users"),
        &[("authorization", &edge_auth)],
        Some(json!({ "userName": "sso-reader@edge.test" })),
    )
    .await?;
    assert_eq!(st, StatusCode::CREATED);
    let sp_sso_uid = sp_sso_u["id"].as_str().ok_or("sp sso uid")?;
    assert_eq!(
        send_json(
            &hosted_app,
            "PATCH",
            &format!("/status-page-scim/v2/{sp_scim_sso_id}/Users/{sp_sso_uid}"),
            &[("authorization", &edge_auth)],
            Some(json!({ "Operations": [{ "op": "replace", "path": "emails", "value": [{ "value": "sso-reader2@edge.test" }] }] })),
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send_json(
            &hosted_app,
            "PATCH",
            &format!("/status-page-scim/v2/{sp_scim_sso_id}/Users/{sp_sso_uid}"),
            &[("authorization", &edge_auth)],
            Some(json!({ "Operations": [{ "op": "replace", "path": "emails", "value": [{ "value": "not-valid" }] }] })),
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // =========================================================================
    // 5. pg_governance.rs:1152 — end_sessions_that_ran_out when rows_affected() == 0 skips audit!
    // =========================================================================
    let ch_client = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let recorder =
        PgAuditLogRecorder::new(pool.clone(), ch_client, make_license_provider(None)?, false);
    sqlx::query(
        r#"INSERT INTO "UserSession"
           (_id, version, "createdAt", "lastActiveAt", "userId", "refreshToken", "refreshTokenExpiresAt", "deviceName", "additionalInfo")
           VALUES ($1, 1, $2, $3, $4, 'rt-skip-race', $5, 'RaceDev', '{"isGlobalLogin":true,"reportsActivityWhileInUse":true}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(now - ChronoDuration::minutes(120))
    .bind(now - ChronoDuration::minutes(90))
    .bind(u_ok)
    .bind(now + ChronoDuration::hours(2))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION skip_session_revoke() RETURNS trigger AS $$ BEGIN RETURN NULL; END; $$ LANGUAGE plpgsql;"#,
    ).execute(&pool).await?;
    sqlx::query(
        r#"CREATE TRIGGER trg_skip_session_revoke BEFORE UPDATE ON "UserSession" FOR EACH ROW EXECUTE FUNCTION skip_session_revoke();"#,
    ).execute(&pool).await?;
    let ended_zero = recorder
        .end_sessions_that_ran_out(
            Some(SessionLengths {
                standard: SessionLengthRule {
                    length_in_minutes: Some(60),
                    idle_timeout_in_minutes: Some(30),
                },
                sso: SessionLengthRule {
                    length_in_minutes: Some(60),
                    idle_timeout_in_minutes: Some(30),
                },
            }),
            now,
        )
        .await?;
    assert_eq!(ended_zero, 0);
    sqlx::query(r#"DROP TRIGGER trg_skip_session_revoke ON "UserSession""#)
        .execute(&pool)
        .await?;

    Ok(())
}
