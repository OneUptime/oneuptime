//! Comprehensive live-PostgreSQL, live-Valkey, and MockStripe tests for Wave 2 billing:
//! - `#14238`: `BillingPaymentMethod` & `BillingInvoice` `ModelHooks` (single-flight, CAS,
//!   Valkey `billing-admission` invalidation, 10m pin throttle, Stripe detach, 5m invoice cache,
//!   per-project Semaphore mutex, `refreshSubscriptionStatus`, `ProjectsServedAgain`, reactivation,
//!   diff-based `keepInvoices`, RBAC table read check, Node refusal messages).
//! - `#14239`: Custom billing POST routes (`/billing-payment-methods/setup`,
//!   `/billing-payment-methods/set-default`, `/billing-invoices/pay`),
//!   `/billing/pay-as-you-go-status` (Valkey verdicts + billing-off), and `/billing/webhook`
//!   (`SubscriptionStatusSync`, payment-method refresh, `invoice.finalized` emailing,
//!   `BillingMarketingEvents`).
//! - `#14240`: All 7 billing worker jobs (`MeteredPlan:ReportTelemetryMeteredPlan` with Valkey
//!   pass cursor + Stripe metered writes + claim/release, `ActiveMonitoring:ReportUsage`,
//!   `PaymentProvider:CheckSubscriptionStatus` with pass cursor + cursor-missing reset,
//!   `PaymentProvider:PopulatePlanNameInProject`, `PaymentProvider:UpdateTeamMembersIfNull`
//!   drifted-seats SQL, `PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue` real
//!   emails, `TeamMember:SyncSubscriptionSeats`, and `TeamMember`/`Monitor` job-enqueueing hooks).
//! - `#13892` & `#14194`: `StripeApi` `get_payment_intent` / `should_send_invoices_by_email` /
//!   `pay_invoice_with_options`, `EnterpriseBillingProvider` (prepaid invoice email + cloud
//!   marketplace `"AI"` & `"SmsOrCall"` recharge recording), and `PgNotificationRechargeService`.

#[path = "support/fake_valkey.rs"]
mod fake_valkey;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/logged.rs"]
mod logged;
#[path = "support/put_off_check.rs"]
mod put_off_check;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use logged::Logged;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::store::pg::PgAiStore;
use ou_app::ai_billing::BillingProviderAiCreditCharger;
use ou_app::balance_recharges::ServerBalanceRecharges;
use ou_auth::crypto_tokens::{JsonWebToken, ResellerClaims, TokenSigningKey};
use ou_billing::{
    payment_not_completed_message, BalanceRecharged, BillingError, BillingProvider, BillingService,
    BillingSettings, InvoiceCharge, InvoiceEmailOptions, LiveUsageAuthorization,
    MarketplaceBalanceRecharge, MarketplaceBalanceType, MeteredPaymentCheck, MeteredPlanPrice,
    MeteredUsageWriteOptions, NewCustomer, ProductType, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlan, SubscriptionPlans, SubscriptionStatus, Trial,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend, ServerCache, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::enterprise_features::CommunityEditionFeatures;
use ou_db_pg::{
    find_table, DbError, DeleteBy, HookContext, InteractionProps, ModelHooks, OnDelete,
    PermissionScope, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UpdateBy, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::billing_projects::BalanceRechargesRelay;
use ou_domain_core::hooks::{ProjectBillingConfig, ProjectHooks};
use ou_ee::billing::{
    amount_in_major_units, billing_settings_from_env, build_pg_billing_router,
    derive_marketing_event, is_subscription_status_active, parse_email_list,
    parse_subscription_status, send_invoice_email, sign_stripe_webhook_payload, status_to_store,
    subscription_plans_from_env, BillingMailer, BillingMarketingEvent, EnterpriseBillingProvider,
    LoggingMarketingEventSink, MarketingEventSink, NotificationBillingMailer,
    NotificationRechargeRequest, PaygVerdict, PgBillingApiState, PgBillingStore,
    PgMeteredPaymentCheck, PgNotificationRechargeService, PgPayAsYouGoService,
    StripeBillingProvider, StripeInvoiceEmailDetails, StripeWebhookEvent, METERED_REPORT_PASS_KEY,
    SUBSCRIPTION_STATUS_PASS_KEY, SUBSCRIPTION_STATUS_RUN_BUDGET,
};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell, BillingInvoiceHooks,
    BillingPaymentMethodHooks, MonitorBillingHooks, TeamMemberBillingHooks,
    ACTIVE_MONITOR_USAGE_REPORT_JOB, BILLING_INVOICE_TABLE, BILLING_PAYMENT_METHOD_TABLE,
    MONITOR_TABLE, TEAM_MEMBER_SEAT_SYNC_JOB, TEAM_MEMBER_TABLE,
};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::plan_change_notices::SubscriptionNotices;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::enterprise_job_catalog;
use ou_ee::workers::{EnterpriseJobContext, EnterpriseJobExecutor};
use ou_jobs::PgJobQueue;
use ou_notifications::sms_or_call_auto_recharge::SmsOrCallAutoRecharge;
use ou_workers::catalog::{DomainJobExecutor, JobDomain, JobKind, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use put_off_check::{PutOffChecks, SERVED_AGAIN};
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use stripe::{list, refusal, reply, Call, MockStripe};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Clone)]
struct SentEmail {
    recipient: String,
    subject: String,
    template: String,
    vars: Map<String, Value>,
    _project_id: Option<Uuid>,
}

#[derive(Debug, Default)]
struct RecordingMailer {
    sent: Mutex<Vec<SentEmail>>,
    fail: Mutex<bool>,
}

impl RecordingMailer {
    fn take(&self) -> Vec<SentEmail> {
        std::mem::take(&mut *self.sent.lock())
    }
}

#[async_trait]
impl BillingMailer for RecordingMailer {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        if *self.fail.lock() {
            return Err("smtp down".to_string());
        }
        self.sent.lock().push(SentEmail {
            recipient: recipient.to_string(),
            subject: subject.to_string(),
            template: template.to_string(),
            vars,
            _project_id: project_id,
        });
        Ok(())
    }
}

#[derive(Debug, Default)]
struct RecordingMarketingSink {
    events: Mutex<Vec<BillingMarketingEvent>>,
}

impl RecordingMarketingSink {
    fn take(&self) -> Vec<BillingMarketingEvent> {
        std::mem::take(&mut *self.events.lock())
    }
}

#[async_trait]
impl MarketingEventSink for RecordingMarketingSink {
    async fn record(&self, event: BillingMarketingEvent) {
        self.events.lock().push(event);
    }
}

async fn send(
    app: &Router,
    method: &str,
    uri: &str,
    headers: &[Header],
    raw_body: Option<Vec<u8>>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = match raw_body {
        Some(bytes) => builder
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(bytes))?,
        None => builder.body(Body::empty())?,
    };
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, val))
}

async fn connect_cache() -> (Arc<dyn ServerCache>, Arc<Semaphore>) {
    if let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") {
        if let Ok(valkey) = ValkeyCacheBackend::connect(&url).await {
            let sem = Arc::new(Semaphore::from_backend(Some(&valkey)));
            return (Arc::new(valkey), sem);
        }
    }
    (
        Arc::new(LocalCacheBackend::new(256)),
        Arc::new(Semaphore::in_process()),
    )
}

#[allow(clippy::too_many_arguments)]
async fn insert_project(
    pool: &PgPool,
    name: &str,
    customer_id: Option<&str>,
    plan_id: Option<&str>,
    sub_id: Option<&str>,
    metered_sub_id: Option<&str>,
    status: Option<&str>,
    metered_status: Option<&str>,
    marketplace: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
            "billingMarketplace")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{}", id.simple()))
    .bind(customer_id)
    .bind(plan_id)
    .bind(sub_id)
    .bind(metered_sub_id)
    .bind(status)
    .bind(metered_status)
    .bind(marketplace)
    .execute(pool)
    .await?;
    // A project with a metered subscription has been billed for its telemetry for a while.
    sqlx::query(
        r#"UPDATE "Project" SET "meteredBillingStartsAt" = NOW() - INTERVAL '30 days'
           WHERE _id = $1 AND "paymentProviderMeteredSubscriptionId" IS NOT NULL"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// How many people the payment provider was last told `project_id` has.
async fn set_seats(pool: &PgPool, project_id: Uuid, seats: Option<i32>) -> Result<(), sqlx::Error> {
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderSubscriptionSeats" = $2 WHERE _id = $1"#)
        .bind(project_id)
        .bind(seats)
        .execute(pool)
        .await?;
    Ok(())
}

async fn insert_monitor_status(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', true, 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("op-{}", status_id.simple()))
    .execute(pool)
    .await?;
    Ok(status_id)
}

fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,990,3,14",
        ),
    ])
}

fn props_with_permission(project_id: Uuid, permission: &str) -> InteractionProps {
    let tid = project_id.to_string();
    let mut tenant_map = HashMap::new();
    tenant_map.insert(
        tid.clone(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission {
                permission: permission.to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: Some(PermissionScope::All),
                team_id: None,
                team_name: None,
            }],
        },
    );
    InteractionProps {
        tenant_id: Some(tid),
        user_id: Some(Uuid::new_v4().to_string()),
        user_tenant_access_permission: tenant_map,
        ..InteractionProps::default()
    }
}

#[tokio::test]
async fn stripe_provider_payment_intent_invoice_email_and_pay_failover() -> TestResult {
    // Pure unit checks for helper functions first.
    assert_eq!(
        payment_not_completed_message("Your card was declined"),
        "Your payment could not be completed: Your card was declined. Please update your payment method in Project Settings > Billing and Invoices > Billing and try again."
    );
    assert_eq!(
        payment_not_completed_message("Declined!"),
        "Your payment could not be completed: Declined! Please update your payment method in Project Settings > Billing and Invoices > Billing and try again."
    );
    assert_eq!(
        payment_not_completed_message("   "),
        "Your payment could not be completed: The payment provider did not accept this payment. Please update your payment method in Project Settings > Billing and Invoices > Billing and try again."
    );

    assert_eq!(
        parse_email_list("Finance@Example.com, bad-email; finance@example.com  ops@test.io"),
        vec!["finance@example.com", "ops@test.io"]
    );
    assert_eq!(amount_in_major_units(1500, "usd"), 15.0);
    assert_eq!(amount_in_major_units(1500, "jpy"), 1500.0);
    assert_eq!(amount_in_major_units(1500, "kwd"), 1.5);
    assert_eq!(
        status_to_store(SubscriptionStatus::Active, true),
        SubscriptionStatus::Active
    );
    // A project whose card failed is served while Stripe goes on trying it, and says so. One
    // Stripe gave up on is active again only once nothing is left to pay.
    for (status, has_unpaid_invoices, stored) in [
        (
            SubscriptionStatus::PastDue,
            false,
            SubscriptionStatus::PastDue,
        ),
        (SubscriptionStatus::Unpaid, true, SubscriptionStatus::Unpaid),
        (
            SubscriptionStatus::Unpaid,
            false,
            SubscriptionStatus::Active,
        ),
    ] {
        assert_eq!(status_to_store(status, has_unpaid_invoices), stored);
    }
    for status in ["active", "trialing", "past_due"] {
        assert!(is_subscription_status_active(status), "{status}");
    }
    for status in ["unpaid", "canceled", "incomplete", "paused"] {
        assert!(!is_subscription_status_active(status), "{status}");
    }
    for (raw, expected) in [
        ("active", SubscriptionStatus::Active),
        ("trialing", SubscriptionStatus::Trialing),
        ("past_due", SubscriptionStatus::PastDue),
        ("canceled", SubscriptionStatus::Canceled),
        ("unpaid", SubscriptionStatus::Unpaid),
        ("incomplete", SubscriptionStatus::Incomplete),
        ("incomplete_expired", SubscriptionStatus::IncompleteExpired),
        ("paused", SubscriptionStatus::Paused),
        ("weird", SubscriptionStatus::Canceled),
    ] {
        assert_eq!(parse_subscription_status(raw), expected);
    }
    for (raw, expected) in [
        ("payment-method", Some(PaygVerdict::PaymentMethod)),
        ("paid-plan", Some(PaygVerdict::PaidPlan)),
        ("reseller", Some(PaygVerdict::Reseller)),
        ("marketplace", Some(PaygVerdict::Marketplace)),
        ("none", Some(PaygVerdict::None)),
        ("bad", None),
    ] {
        assert_eq!(PaygVerdict::parse(raw), expected);
    }

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_123"),
        ("WATCHED_TABLE_STRIPE_PRICE_ID", "price_wt"),
        ("SUBSCRIPTION_PLAN_FREE", "Free,p_fm,p_fy,0,0,1,0"),
        ("SUBSCRIPTION_PLAN_BASIC", "Basic,p_bm,p_by,10,100,1,0"),
        ("SUBSCRIPTION_PLAN_GROWTH", "Growth,p_gm,p_gy,22,220,2,14"),
    ]);
    let settings = billing_settings_from_env(&env);
    assert!(settings.enabled && settings.test_environment);
    let parsed_plans = subscription_plans_from_env(&env);
    assert_eq!(parsed_plans.plan_type("p_bm")?, "Basic");
    assert_eq!(parsed_plans.plan_type("p_gm")?, "Growth");

    // LoggingMarketingEventSink coverage.
    let log_sink = LoggingMarketingEventSink;
    log_sink
        .record(BillingMarketingEvent::InvoicePaid {
            project_id: None,
            invoice_id: "in_log".into(),
            customer_id: "cus_1".into(),
            amount: 10.0,
            currency: "usd".into(),
        })
        .await;

    // MockStripe tests for get_payment_intent, should_send_invoices_by_email, get_invoice_email_details, pay_invoice_with_options.
    let mock = MockStripe::default();
    mock.on(
        "GET /payment_intents/pi_1",
        vec![reply(
            200,
            json!({
                "id": "pi_1",
                "status": "requires_action",
                "client_secret": "pi_1_secret_xyz",
                "payment_method": { "id": "pm_1" },
                "last_payment_error": { "message": "3DS needed" }
            }),
        )],
    );
    mock.on(
        "GET /customers/cus_email_on",
        vec![reply(
            200,
            json!({ "id": "cus_email_on", "metadata": { "send_invoices_by_email": "true" } }),
        )],
    );
    mock.on(
        "GET /customers/cus_deleted",
        vec![reply(200, json!({ "id": "cus_deleted", "deleted": true }))],
    );
    mock.on(
        "GET /invoices/in_det",
        vec![reply(
            200,
            json!({
                "id": "in_det",
                "number": "INV-100",
                "created": 1_700_000_000,
                "amount_due": 4900,
                "currency": "usd",
                "invoice_pdf": "https://stripe.test/in_det.pdf",
                "description": "AI Credits",
                "customer_email": "billing@acme.test",
                "customer": "cus_email_on"
            }),
        )],
    );

    // pay_invoice_with_options: 1) no payment methods -> BadData.
    mock.on(
        "GET /payment_methods",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 2) failover from card decline to 2nd card success:
            list(
                json!([
                    { "id": "pm_1", "card": { "brand": "visa", "last4": "1111" } },
                    { "id": "pm_2", "card": { "brand": "mastercard", "last4": "2222" } },
                    { "id": "pm_3", "card": { "brand": "amex", "last4": "3333" } },
                    { "id": "pm_4", "card": { "brand": "visa", "last4": "4444" } },
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 3) authentication_required when promptable stops immediately:
            list(
                json!([
                    { "id": "pm_a", "card": { "brand": "visa", "last4": "1111" } },
                    { "id": "pm_b", "card": { "brand": "visa", "last4": "2222" } },
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 4) invoice_payment_intent_requires_action always stops immediately:
            list(
                json!([{ "id": "pm_a", "card": { "brand": "visa", "last4": "1111" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 5) all 3 methods fail with payment_method_ error -> returns last error:
            list(
                json!([
                    { "id": "pm_1", "card": { "brand": "visa", "last4": "1111" } },
                    { "id": "pm_2", "card": { "brand": "visa", "last4": "2222" } },
                    { "id": "pm_3", "card": { "brand": "visa", "last4": "3333" } },
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /customers/cus_empty",
        vec![reply(
            200,
            json!({ "id": "cus_empty", "invoice_settings": {} }),
        )],
    );
    mock.on(
        "GET /customers/cus_failover",
        vec![
            reply(
                200,
                json!({ "id": "cus_failover", "invoice_settings": { "default_payment_method": "pm_1" } }),
            ),
            reply(
                200,
                json!({ "id": "cus_failover", "invoice_settings": { "default_payment_method": "pm_a" } }),
            ),
            reply(
                200,
                json!({ "id": "cus_failover", "invoice_settings": { "default_payment_method": "pm_a" } }),
            ),
            reply(
                200,
                json!({ "id": "cus_failover", "invoice_settings": { "default_payment_method": "pm_1" } }),
            ),
        ],
    );
    mock.on(
        "POST /invoices/in_pay_1/pay",
        vec![
            refusal(402, "card_error", Some("card_declined"), "Declined."),
            reply(200, json!({ "id": "in_pay_1", "status": "paid" })),
        ],
    );
    mock.on(
        "POST /invoices/in_pay_3ds/pay",
        vec![refusal(
            402,
            "card_error",
            Some("authentication_required"),
            "3DS required",
        )],
    );
    mock.on(
        "POST /invoices/in_pay_action/pay",
        vec![refusal(
            400,
            "invalid_request_error",
            Some("invoice_payment_intent_requires_action"),
            "Action required",
        )],
    );
    mock.on(
        "POST /invoices/in_pay_all_fail/pay",
        vec![
            refusal(
                400,
                "invalid_request_error",
                Some("payment_method_unactivated"),
                "Unactivated 1",
            ),
            refusal(
                400,
                "invalid_request_error",
                Some("bank_account_unusable"),
                "Unusable 2",
            ),
            refusal(402, "card_error", Some("card_declined"), "Declined 3"),
        ],
    );

    let base = mock.serve().await?;
    let stripe = StripeBillingProvider::new("sk_test_w2", Some(base))?.with_retry_scale_ms(1);

    let pi = stripe.get_payment_intent("pi_1").await?;
    assert_eq!(pi.status, "requires_action");
    assert_eq!(pi.client_secret.as_deref(), Some("pi_1_secret_xyz"));
    assert_eq!(pi.payment_method_id.as_deref(), Some("pm_1"));
    assert_eq!(pi.last_payment_error_message.as_deref(), Some("3DS needed"));

    assert!(stripe.should_send_invoices_by_email("cus_email_on").await?);
    assert!(!stripe.should_send_invoices_by_email("cus_deleted").await?);

    let details = stripe.get_invoice_email_details("in_det").await?;
    assert_eq!(details.number.as_deref(), Some("INV-100"));
    assert_eq!(details.amount_due, 4900);

    // send_invoice_email helper: explicit recipients, customer_email fallback, empty recipients, mail error.
    let mailer = RecordingMailer::default();
    assert_eq!(
        send_invoice_email(
            &mailer,
            &details,
            &["fin@acme.test".to_string()],
            Some(Uuid::new_v4()),
            "https://oneuptime.test/",
            Utc::now(),
        )
        .await,
        Ok(())
    );
    assert_eq!(
        send_invoice_email(&mailer, &details, &[], None, "", Utc::now()).await,
        Ok(())
    );
    let sent = mailer.take();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].template, "Invoice.hbs");
    assert_eq!(sent[0].subject, "Invoice #INV-100 from OneUptime");
    assert!(sent[0].vars["dashboardLink"]
        .as_str()
        .unwrap_or_default()
        .contains("/settings/billing"));
    assert_eq!(sent[1].recipient, "billing@acme.test");

    let empty_details = StripeInvoiceEmailDetails {
        customer_email: None,
        ..details.clone()
    };
    assert_eq!(
        send_invoice_email(&mailer, &empty_details, &[], None, "", Utc::now()).await,
        Ok(())
    );
    assert!(mailer.take().is_empty());
    *mailer.fail.lock() = true;
    assert_eq!(
        send_invoice_email(&mailer, &details, &["a@b.com".into()], None, "", Utc::now()).await,
        Err("smtp down".to_string())
    );

    assert!(matches!(
        stripe
            .pay_invoice_with_options("cus_empty", "in_x", true)
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("Payment Method not added")
    ));
    let paid = stripe
        .pay_invoice_with_options("cus_failover", "in_pay_1", true)
        .await?;
    assert_eq!(paid.status, "paid");
    assert!(stripe
        .pay_invoice_with_options("cus_failover", "in_pay_3ds", true)
        .await
        .is_err());
    assert!(stripe
        .pay_invoice_with_options("cus_failover", "in_pay_action", false)
        .await
        .is_err());
    assert!(stripe
        .pay_invoice_with_options("cus_failover", "in_pay_all_fail", false)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn enterprise_billing_provider_and_notification_recharge_end_to_end() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_cache, semaphore) = connect_cache().await;

    let mock = MockStripe::default();
    // Delegate smoke calls + prepaid invoice + email fetch + payment method checks.
    mock.on(
        "POST /customers",
        vec![reply(200, json!({ "id": "cus_new" }))],
    );
    mock.on(
        "GET /coupons/PROMO1",
        vec![reply(200, json!({ "id": "PROMO1", "valid": true }))],
    );
    mock.on("GET /customers/cus_ent", vec![
        reply(200, json!({ "id": "cus_ent", "balance": -500, "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
        reply(200, json!({ "id": "cus_ent", "invoice_settings": { "default_payment_method": "pm_1" }, "metadata": { "send_invoices_by_email": "true" } })),
    ]);
    mock.on(
        "POST /setup_intents",
        vec![reply(200, json!({ "client_secret": "seti_sec" }))],
    );
    mock.on("GET /subscriptions", vec![list(json!([]), false)]);
    mock.on("GET /subscriptions/sub_e", vec![
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [{ "id": "si_1", "price": { "id": "price_1" }, "quantity": 1 }] } })),
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [{ "id": "si_1", "price": { "id": "price_1" }, "quantity": 1 }] } })),
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [{ "id": "si_1", "price": { "id": "price_1" }, "quantity": 1 }] } })),
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [{ "id": "si_1", "price": { "id": "price_1" }, "quantity": 1 }] } })),
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [{ "id": "si_1", "price": { "id": "price_1" }, "quantity": 1 }] } })),
    ]);
    mock.on("POST /subscriptions", vec![
        reply(200, json!({ "id": "sub_plan_new", "customer": "cus_ent", "status": "active", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_met_new", "customer": "cus_ent", "status": "active", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_met_only", "customer": "cus_ent", "status": "active", "items": { "data": [] } })),
    ]);
    mock.on("POST /subscriptions/sub_e", vec![
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "active", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_e", "customer": "cus_ent", "status": "trialing", "items": { "data": [] } })),
    ]);
    mock.on(
        "DELETE /subscriptions/sub_e",
        vec![reply(200, json!({ "id": "sub_e", "status": "canceled" }))],
    );
    mock.on(
        "POST /subscription_items/si_1",
        vec![reply(200, json!({ "id": "si_1" }))],
    );
    mock.on(
        "POST /subscription_items/si_1/usage_records",
        vec![reply(200, json!({ "id": "mbur_1" }))],
    );
    mock.on(
        "GET /payment_methods/pm_1",
        vec![
            reply(200, json!({ "id": "pm_1", "customer": "cus_ent" })),
            reply(200, json!({ "id": "pm_1", "customer": "cus_ent" })),
        ],
    );
    mock.on(
        "POST /customers/cus_ent",
        vec![
            reply(200, json!({ "id": "cus_ent" })),
            reply(200, json!({ "id": "cus_ent" })),
        ],
    );
    mock.on(
        "POST /payment_methods/pm_1/detach",
        vec![reply(200, json!({ "id": "pm_1" }))],
    );
    mock.on(
        "GET /payment_methods",
        vec![
            // has_payment_methods -> true
            list(
                json!([{ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            // get_payment_methods (4 types)
            list(
                json!([
                    { "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } },
                    { "id": "pm_2", "card": { "brand": "visa", "last4": "1111" } }
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // delete_payment_method -> get_payment_methods (4 types)
            list(
                json!([
                    { "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } },
                    { "id": "pm_2", "card": { "brand": "visa", "last4": "1111" } }
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // pay_invoice_with_options -> get_payment_methods (4 types)
            list(
                json!([{ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    // What the recharges read after that.
    mock.customer_holds("cus_ent", &["pm_1"]);
    mock.on(
        "GET /payment_intents/pi_e",
        vec![reply(200, json!({ "id": "pi_e", "status": "succeeded" }))],
    );
    mock.on("GET /invoices", vec![list(json!([]), false)]);
    mock.on("GET /invoices/in_e", vec![reply(200, json!({ "id": "in_e", "amount_due": 100, "currency": "usd", "status": "paid", "customer": "cus_ent" }))]);
    mock.on(
        "POST /invoices/in_e/pay",
        vec![
            reply(200, json!({ "id": "in_e", "status": "paid" })),
            reply(200, json!({ "id": "in_e", "status": "paid" })),
        ],
    );
    mock.on(
        "POST /invoices/in_e/void",
        vec![reply(200, json!({ "id": "in_e", "status": "void" }))],
    );
    // Prepaid invoice creation (4 invocations: direct, email ok, email detail fetch error, notif recharge ok, notif recharge declined).
    mock.on(
        "POST /invoices",
        vec![
            reply(200, json!({ "id": "in_pre_1" })),
            reply(200, json!({ "id": "in_pre_2" })),
            reply(200, json!({ "id": "in_pre_3" })),
            reply(200, json!({ "id": "in_pre_4" })),
            reply(200, json!({ "id": "in_pre_5" })),
        ],
    );
    mock.on(
        "POST /invoiceitems",
        vec![
            reply(200, json!({ "id": "ii_1" })),
            reply(200, json!({ "id": "ii_2" })),
            reply(200, json!({ "id": "ii_3" })),
            reply(200, json!({ "id": "ii_4" })),
            reply(200, json!({ "id": "ii_5" })),
        ],
    );
    for id in ["in_pre_1", "in_pre_2", "in_pre_3", "in_pre_4", "in_pre_5"] {
        mock.on(
            &format!("POST /invoices/{id}/finalize"),
            vec![reply(200, json!({ "id": id, "status": "open" }))],
        );
    }
    for id in ["in_pre_1", "in_pre_2", "in_pre_3", "in_pre_4"] {
        mock.on(
            &format!("POST /invoices/{id}/pay"),
            vec![reply(200, json!({ "id": id, "status": "paid" }))],
        );
    }
    mock.on(
        "POST /invoices/in_pre_5/pay",
        vec![refusal(
            402,
            "card_error",
            Some("card_declined"),
            "Card declined",
        )],
    );
    mock.on(
        "POST /invoices/in_pre_5/void",
        vec![reply(200, json!({ "id": "in_pre_5", "status": "void" }))],
    );
    mock.on(
        "GET /invoices/in_pre_2",
        vec![reply(
            200,
            json!({
                "id": "in_pre_2", "number": "PRE-2", "created": 1_700_000_000, "amount_due": 5000,
                "currency": "usd", "invoice_pdf": "https://stripe.test/pre2.pdf",
                "customer_email": "fallback@ent.test", "customer": "cus_ent"
            }),
        )],
    );
    mock.on(
        "GET /invoices/in_pre_3",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "gone",
        )],
    );
    mock.on(
        "GET /invoices/in_pre_4",
        vec![reply(
            200,
            json!({
                "id": "in_pre_4", "number": "PRE-4", "created": 1_700_000_000, "amount_due": 2500,
                "currency": "usd", "customer_email": "fallback@ent.test", "customer": "cus_ent"
            }),
        )],
    );

    let base = mock.serve().await?;
    let stripe =
        Arc::new(StripeBillingProvider::new("sk_test_ent", Some(base))?.with_retry_scale_ms(1));
    let mailer = Arc::new(RecordingMailer::default());
    let enterprise = EnterpriseBillingProvider::new(
        Arc::clone(&stripe),
        pool.clone(),
        Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>),
        "https://app.oneuptime.test",
    );
    assert!(format!("{enterprise:?}").contains("EnterpriseBillingProvider"));

    // Cover every delegated BillingProvider method on EnterpriseBillingProvider.
    assert_eq!(
        enterprise
            .create_customer(NewCustomer {
                id: "p1",
                name: "Acme",
                email: "a@acme.test",
            })
            .await?,
        "cus_new"
    );
    let plan = SubscriptionPlan::from_env_value("Growth,price_1,price_1y,22,220,2,0");
    let _ = enterprise
        .subscribe_to_plan(SubscribeToPlan {
            project_id: "p1",
            customer_id: "cus_ent",
            plan: &plan,
            quantity: 1,
            is_yearly: false,
            trial: Trial::None,
            default_payment_method_id: None,
            promo_code: None,
            server_metered_plans: &[],
        })
        .await?;
    let _ = enterprise
        .subscribe_to_metered_plan(SubscribeToMeteredPlan {
            project_id: "p1",
            customer_id: "cus_ent",
            server_metered_plans: &[],
            trial_date: None,
            default_payment_method_id: None,
            promo_code: None,
            metadata: &[],
        })
        .await?;
    assert!(enterprise.is_promo_code_valid("PROMO1").await?);
    let _ = enterprise
        .change_plan(
            "sub_e",
            &[SubscriptionItemSpec {
                item_id: "si_1".into(),
                price_id: "price_1".into(),
                quantity: Some(1),
            }],
            "price_2",
        )
        .await?;
    enterprise.change_quantity("sub_e", 2, "price_1").await?;

    struct AlwaysOkCheck;
    #[async_trait]
    impl MeteredPaymentCheck for AlwaysOkCheck {
        async fn require_metered_subscription_payment(
            &self,
            _: &str,
            _: Option<&LiveUsageAuthorization>,
        ) -> Result<(), BillingError> {
            Ok(())
        }
    }
    let mp_price = MeteredPlanPrice {
        product_type: ProductType::Logs,
        price_id: Some("price_1".into()),
    };
    enterprise
        .add_or_update_metered_pricing(
            "sub_e",
            &mp_price,
            10,
            MeteredUsageWriteOptions::new(&AlwaysOkCheck),
        )
        .await?;
    let _ = enterprise.pay_invoice("in_e").await?;
    let _ = enterprise
        .extend_trial("sub_e", 7, Utc::now().timestamp())
        .await?;
    enterprise.cancel_subscription("sub_e").await?;
    assert_eq!(enterprise.get_customer_balance("cus_ent").await?, -500);
    assert_eq!(enterprise.get_subscription_items("sub_e").await?.len(), 1);
    assert_eq!(enterprise.get_subscription("sub_e").await?.id, "sub_e");
    assert_eq!(
        enterprise.get_subscription_status("sub_e").await?,
        SubscriptionStatus::Active
    );
    assert!(enterprise
        .list_subscription_statuses(None, 10)
        .await?
        .subscriptions
        .is_empty());
    assert!(enterprise.has_payment_methods("cus_ent").await?);
    // A customer of no stamp yet starts now.
    let first_pass = Utc::now();
    assert_eq!(
        enterprise
            .metered_billing_start("cus_first", first_pass)
            .await?,
        first_pass
    );
    assert_eq!(enterprise.get_payment_methods("cus_ent").await?.len(), 2);
    enterprise
        .set_default_payment_method("cus_ent", "pm_1")
        .await?;
    enterprise
        .make_payment_method_default("cus_ent", "pm_1")
        .await?;
    let _ = enterprise
        .sync_subscription_payment_methods_with_customer_default("cus_ent")
        .await?;
    enterprise.delete_payment_method("cus_ent", "pm_1").await?;
    let _ = enterprise
        .pay_invoice_with_options("cus_ent", "in_e", true)
        .await?;
    assert_eq!(
        enterprise.get_setup_intent_secret("cus_ent").await?,
        "seti_sec"
    );
    assert!(enterprise.get_invoices("cus_ent").await?.is_empty());
    assert_eq!(enterprise.get_invoice("cus_ent", "in_e").await?.id, "in_e");
    assert_eq!(
        enterprise.get_payment_intent("pi_e").await?.status,
        "succeeded"
    );
    assert!(enterprise.should_send_invoices_by_email("cus_ent").await?);
    enterprise.void_invoice("in_e").await?;

    // Prepaid invoice: without email, with email (finance address), and with detail-fetch error (never voids paid invoice!).
    enterprise
        .generate_invoice_and_charge_customer(InvoiceCharge {
            customer_id: "cus_ent",
            item_text: "AI Balance Recharge",
            amount_in_usd: 25.0,
        })
        .await?;
    let pid_mail = Uuid::new_v4();
    let pid_mail_str = pid_mail.to_string();
    enterprise
        .generate_invoice_and_charge_customer_with_email(
            InvoiceCharge {
                customer_id: "cus_ent",
                item_text: "AI Balance Recharge",
                amount_in_usd: 50.0,
            },
            Some(InvoiceEmailOptions {
                send_invoice_by_email: true,
                recipient_emails: &["finance@ent.test"],
                project_id: Some(&pid_mail_str),
            }),
        )
        .await?;
    let emails = mailer.take();
    assert_eq!(emails.len(), 1);
    assert_eq!(emails[0].recipient, "finance@ent.test");
    assert_eq!(emails[0].template, "Invoice.hbs");

    // Invoice detail lookup error after payment succeeds must NOT fail or void the paid invoice.
    enterprise
        .generate_invoice_and_charge_customer_with_email(
            InvoiceCharge {
                customer_id: "cus_ent",
                item_text: "AI Balance Recharge",
                amount_in_usd: 20.0,
            },
            Some(InvoiceEmailOptions {
                send_invoice_by_email: true,
                recipient_emails: &["finance@ent.test"],
                project_id: Some(&pid_mail_str),
            }),
        )
        .await?;

    // Cloud marketplace AI & SMS/Call recharge recording (#14194, #13892).
    let mp_project = insert_project(
        &pool,
        "MP Project",
        None,
        None,
        None,
        None,
        Some("active"),
        None,
        Some("AWS"),
    )
    .await?;
    let mp_pid_str = mp_project.to_string();

    // Invalid amount, invalid UUID, missing purchase, inactive purchase, invalid marketplace kind, active purchase.
    assert!(matches!(
        enterprise
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &mp_pid_str,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 0.0,
                is_automatic: false,
            })
            .await,
        Err(BillingError::BadData(msg)) if msg == "Invalid amount"
    ));
    assert!(matches!(
        enterprise
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: "not-a-uuid",
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 25.0,
                is_automatic: false,
            })
            .await,
        Err(BillingError::BadData(msg)) if msg == "Invalid project ID"
    ));
    assert!(matches!(
        enterprise
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &mp_pid_str,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 25.0,
                is_automatic: false,
            })
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("its cloud marketplace")
    ));

    let sub_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription"
           (_id, version, "projectId", marketplace, "externalCustomerId", "externalSubscriptionId", status)
           VALUES ($1, 1, $2, 'AWS', 'aws_c1', 'aws_s1', 'Cancelled')"#,
    )
    .bind(sub_row_id)
    .bind(mp_project)
    .execute(&pool)
    .await?;
    assert!(matches!(
        enterprise
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &mp_pid_str,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 25.0,
                is_automatic: false,
            })
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("AWS Marketplace")
    ));

    // Unknown marketplace string while active.
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET status = 'Active', marketplace = 'unknown' WHERE _id = $1"#)
        .bind(sub_row_id)
        .execute(&pool)
        .await?;
    assert!(matches!(
        enterprise
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &mp_pid_str,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 25.0,
                is_automatic: false,
            })
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("its cloud marketplace")
    ));

    // Active AWS purchase records AI charge!
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET marketplace = 'AWS' WHERE _id = $1"#)
        .bind(sub_row_id)
        .execute(&pool)
        .await?;
    let recharged = enterprise
        .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
            project_id: &mp_pid_str,
            balance_type: MarketplaceBalanceType::Ai,
            amount_in_usd: 50.0,
            is_automatic: true,
        })
        .await?;
    let credited = BalanceRecharged::Credited {
        amount_in_cents: 5000,
        balance_in_cents: 5000,
    };
    assert_eq!(recharged, credited);
    let charge: (Uuid, String, String, f64, bool) = sqlx::query_as(
        r#"SELECT "marketplaceSubscriptionId", marketplace, "balanceType",
                  "amountInUSD"::float8, "isAutomatic"
             FROM "MarketplaceCharge" WHERE "projectId" = $1"#,
    )
    .bind(mp_project)
    .fetch_one(&pool)
    .await?;
    let (aws, ai) = ("AWS".to_string(), "AI".to_string());
    assert_eq!(charge, (sub_row_id, aws, ai, 50.0, true));

    // PgNotificationRechargeService (#13892): Stripe + Cloud Marketplace + refusals + owner email.
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let recharge_svc = PgNotificationRechargeService::new(
        Arc::clone(&store),
        Arc::clone(&semaphore),
        Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>),
        "https://app.oneuptime.test",
    );
    assert!(format!("{recharge_svc:?}").contains("PgNotificationRechargeService"));

    let stripe_proj = insert_project(
        &pool,
        "Stripe Project",
        Some("cus_ent"),
        Some("price_growth_m"),
        Some("sub_e"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "sendInvoicesByEmail" = true, "financeAccountingEmail" = 'ap@stripeproj.test'
           WHERE _id = $1"#,
    )
    .bind(stripe_proj)
    .execute(&pool)
    .await?;

    // Add a project owner to receive recharge confirmation email.
    let owner_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'owner@stripeproj.test', 'owner-sp')"#)
        .bind(owner_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'owners-sp')"#)
        .bind(team_id)
        .bind(stripe_proj)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4())
        .bind(stripe_proj)
        .bind(team_id)
        .bind(owner_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission") VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#)
        .bind(Uuid::new_v4())
        .bind(stripe_proj)
        .bind(team_id)
        .execute(&pool)
        .await?;

    // Refusals: billing disabled, out of bounds, missing provider, missing project, missing customer.
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: stripe_proj,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: true,
                },
                false,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg == "Billing is not enabled"
    ));
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: stripe_proj,
                    amount_in_usd: 10.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("$20 and $1000")
    ));
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: stripe_proj,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                None,
            )
            .await,
        Err(BillingError::NotEnabled)
    ));
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: Uuid::new_v4(),
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg == "Project not found"
    ));

    let no_cust_proj =
        insert_project(&pool, "NoCust", None, None, None, None, None, None, None).await?;
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: no_cust_proj,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg == "Payment Provider customer not found"
    ));

    // Marketplace SMS/Call recharge credits balance atomically and creates MarketplaceCharge("SmsOrCall")!
    let mp_bal = recharge_svc
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: mp_project,
                amount_in_usd: 30.0,
                is_automatic: false,
                send_owner_confirmation_email: false,
            },
            true,
            Some(&enterprise),
        )
        .await?;
    assert_eq!(mp_bal, 3000);
    let sms_mp_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MarketplaceCharge" WHERE "projectId" = $1 AND "balanceType" = 'SmsOrCall'"#,
    )
    .bind(mp_project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sms_mp_count, 1);

    // Stripe SMS/Call recharge credits balance, emails finance invoice + owner confirmation!
    let new_bal = recharge_svc
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: stripe_proj,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true,
            },
            true,
            Some(&enterprise),
        )
        .await?;
    assert_eq!(new_bal, 2500);
    let sent = mailer.take();
    assert_eq!(sent.len(), 2);
    assert!(sent
        .iter()
        .any(|m| m.template == "Invoice.hbs" && m.recipient == "ap@stripeproj.test"));
    assert!(sent
        .iter()
        .any(|m| m.template == "SimpleMessage.hbs" && m.recipient == "owner@stripeproj.test"));

    // Stripe card declined formats actionable refusal and does NOT credit balance!
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: stripe_proj,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("Your payment could not be completed: Card declined.")
    ));

    // No payment method on customer refuses with NO_PAYMENT_METHODS_MESSAGE!
    mock.customer_holds("cus_ent", &[]);
    assert!(matches!(
        recharge_svc
            .recharge_balance(
                NotificationRechargeRequest {
                    project_id: stripe_proj,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                    send_owner_confirmation_email: false,
                },
                true,
                Some(&enterprise),
            )
            .await,
        Err(BillingError::BadData(msg)) if msg.contains("Payment Method not added")
    ));

    // Exercise NotificationBillingMailer::from_env constructor & Debug (error path on empty email config).
    let env = EnvSource::from_pairs([("BILLING_ENABLED", "true")]);
    let prod_mailer =
        NotificationBillingMailer::from_env(pool.clone(), &env, None, "https://app.test");
    assert!(format!("{prod_mailer:?}").contains("NotificationBillingMailer"));
    assert!(prod_mailer
        .send_template("a@b.test", "Subj", "Invoice.hbs", Map::new(), None)
        .await
        .is_err());

    Ok(())
}

#[tokio::test]
async fn billing_model_hooks_refresh_cache_lock_detach_and_enqueue_jobs() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (cache, semaphore) = connect_cache().await;

    let project_id = insert_project(
        &pool,
        "Hooks Proj",
        Some("cus_hooks"),
        Some("price_free_m"),
        Some("sub_hooks_plan"),
        Some("sub_hooks_metered"),
        Some("unpaid"),
        Some("unpaid"),
        None,
    )
    .await?;
    set_seats(&pool, project_id, Some(1)).await?;
    let mon_status_id = insert_monitor_status(&pool, project_id).await?;
    let checks = PutOffChecks::of(&pool, project_id).await?;

    let mock = MockStripe::default();
    mock.on(
        "GET /payment_methods",
        vec![
            // 1st PaymentMethod sync (4 types):
            list(
                json!([
                    { "id": "pm_h1", "card": { "brand": "visa", "last4": "4242" } },
                    { "id": "pm_h2", "card": { "brand": "visa", "last4": "5555" } },
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 2nd PaymentMethod sync (after delete, 4 types):
            list(
                json!([
                    { "id": "pm_h1", "card": { "brand": "visa", "last4": "4242" } },
                    { "id": "pm_h2", "card": { "brand": "visa", "last4": "5555" } },
                ]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 3rd PaymentMethod check (inside reactiveSubscription -> change_plan_full, 4 types):
            list(
                json!([{ "id": "pm_h1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            // 4th PaymentMethod check (inside MonitorBillingHooks PAYG check, 4 types):
            list(
                json!([{ "id": "pm_h1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on("GET /customers/cus_hooks", vec![
        reply(200, json!({ "id": "cus_hooks", "invoice_settings": { "default_payment_method": "pm_h1" } })),
        // syncSubscriptionPaymentMethodsWithCustomerDefault reads customer + subscriptions:
        reply(200, json!({ "id": "cus_hooks", "invoice_settings": { "default_payment_method": "pm_h1" } })),
        // delete_payment_method -> get_payment_methods + sync:
        reply(200, json!({ "id": "cus_hooks", "invoice_settings": { "default_payment_method": "pm_h1" } })),
        reply(200, json!({ "id": "cus_hooks", "invoice_settings": { "default_payment_method": "pm_h1" } })),
    ]);
    mock.on("GET /subscriptions", vec![
        list(json!([{ "id": "sub_hooks_plan", "status": "active", "default_payment_method": "pm_old" }]), false),
        list(json!([]), false),
    ]);
    mock.on(
        "POST /subscriptions/sub_hooks_plan",
        vec![reply(200, json!({ "id": "sub_hooks_plan" }))],
    );
    mock.on(
        "GET /payment_methods/pm_h2",
        vec![reply(
            200,
            json!({ "id": "pm_h2", "customer": "cus_hooks" }),
        )],
    );
    mock.on(
        "POST /payment_methods/pm_h2/detach",
        vec![reply(200, json!({ "id": "pm_h2" }))],
    );

    // Invoice hooks: refreshSubscriptionStatus sees unpaid -> getInvoices sees all paid -> calls reactiveSubscription
    // -> replaces both, as Stripe charges an unpaid one no more -> marks active & resumes MonitorProbe!
    for (old, new) in [
        ("sub_hooks_plan", "sub_hooks_plan_2"),
        ("sub_hooks_metered", "sub_hooks_metered_2"),
    ] {
        let is = |id: &str, status: &str| {
            let items = json!({ "data": [{ "id": "si_h1", "price": { "id": "price_growth_m" } }] });
            reply(
                200,
                json!({ "id": id, "status": status, "customer": "cus_hooks", "items": items }),
            )
        };
        // Read by refreshSubscriptionStatus, and inside reactiveSubscription -> change_plan_full:
        let route = format!("GET /subscriptions/{old}");
        mock.on(&route, vec![is(old, "unpaid"); 2]);
        mock.on("POST /subscriptions", vec![is(new, "active")]);
        // Post-reactivation status read, and second BillingInvoice find after cache invalidation:
        let route = format!("GET /subscriptions/{new}");
        mock.on(&route, vec![is(new, "active"); 2]);
    }
    mock.on("GET /invoices", vec![
        // 1st inside refresh_subscription_status (all paid -> reactivate!)
        list(json!([
            { "id": "in_h1", "amount_due": 2000, "currency": "usd", "status": "paid", "invoice_pdf": "https://s/1.pdf", "customer": "cus_hooks", "subscription": "sub_hooks_plan", "created": 1_700_000_000, "number": "H-1" }
        ]), false),
        // 2nd inside BillingInvoiceHooks::on_before_find -> keep_invoices inserts in_h1 & in_h2:
        list(json!([
            { "id": "in_h1", "amount_due": 2000, "currency": "usd", "status": "paid", "invoice_pdf": "https://s/1.pdf", "customer": "cus_hooks", "subscription": "sub_hooks_plan", "created": 1_700_000_000, "number": "H-1" },
            { "id": "in_h2", "amount_due": 3000, "currency": "usd", "status": "paid", "invoice_pdf": "https://s/2.pdf", "customer": "cus_hooks", "subscription": "sub_hooks_plan", "created": 1_700_000_100, "number": "H-2" }
        ]), false),
        // 3rd after cache invalidation: in_h1 updated, in_h2 removed!
        list(json!([
            { "id": "in_h1", "amount_due": 2500, "currency": "usd", "status": "paid", "invoice_pdf": "https://s/1b.pdf", "customer": "cus_hooks", "subscription": "sub_hooks_plan", "created": 1_700_000_000, "number": "H-1B" }
        ]), false),
    ]);

    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_hooks", Some(base))?.with_retry_scale_ms(1));

    let runtime_cell = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::clone(&stripe)),
        cache: Some(cache.clone()),
        semaphore: Arc::clone(&semaphore),
        plans: test_plans(),
        notices: SubscriptionNotices {
            cache: Some(cache.clone()),
            ..SubscriptionNotices::default()
        },
        ..BillingHookRuntime::default()
    }));
    assert!(format!("{:?}", runtime_cell.get()).contains("BillingHookRuntime"));
    assert!(format!(
        "{:?}",
        BillingPaymentMethodHooks::new(Arc::clone(&runtime_cell))
    )
    .contains("BillingPaymentMethodHooks"));
    assert!(
        format!("{:?}", BillingInvoiceHooks::new(Arc::clone(&runtime_cell)))
            .contains("BillingInvoiceHooks")
    );
    assert!(format!(
        "{:?}",
        TeamMemberBillingHooks::new(Arc::clone(&runtime_cell))
    )
    .contains("TeamMemberBillingHooks"));
    assert!(
        format!("{:?}", MonitorBillingHooks::new(Arc::clone(&runtime_cell)))
            .contains("MonitorBillingHooks")
    );

    let mut registry = PgHookRegistry::new();
    register_billing_model_hooks(&mut registry, Arc::clone(&runtime_cell))?;
    let cfg = PgServiceConfig {
        hooks: registry,
        ..PgServiceConfig::default()
    };
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);

    let pm_table =
        find_table(BILLING_PAYMENT_METHOD_TABLE).ok_or("missing BillingPaymentMethod")?;
    let inv_table = find_table(BILLING_INVOICE_TABLE).ok_or("missing BillingInvoice")?;
    let tm_table = find_table(TEAM_MEMBER_TABLE).ok_or("missing TeamMember")?;
    let mon_table = find_table(MONITOR_TABLE).ok_or("missing Monitor")?;

    // 1. Missing tenant -> BadData("ProjectID not found.")
    assert!(matches!(
        svc.find_by(pm_table, Map::new(), None, None, 0, 10, &InteractionProps::root(), false).await,
        Err(DbError::BadData(msg)) if msg == "ProjectID not found."
    ));
    // 2. Caller without ReadBillingPaymentMethod permission refused BEFORE touching Stripe!
    let no_perm_props = props_with_permission(project_id, "ReadIncident");
    assert!(svc
        .find_by(
            pm_table,
            Map::new(),
            None,
            None,
            0,
            10,
            &no_perm_props,
            false
        )
        .await
        .is_err());

    // Seed Valkey billing-admission verdict before read to confirm hook invalidates it!
    let verdict_key = PgPayAsYouGoService::verdict_key(project_id);
    let gen_key = PgPayAsYouGoService::generation_key(project_id);
    cache
        .set(
            &verdict_key,
            "none|0".to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;

    // 3. Valid read triggers Stripe sync, replaces rows, clears stale pin, updates Project CAS, invalidates Valkey!
    let read_pm_props = props_with_permission(project_id, "ReadBillingPaymentMethod");
    // A read answers only the columns it names.
    let pm_select = Map::from_iter([(
        "paymentProviderPaymentMethodId".to_string(),
        Value::Bool(true),
    )]);
    let res = svc
        .find_by(
            pm_table,
            Map::new(),
            Some(&pm_select),
            None,
            0,
            10,
            &read_pm_props,
            false,
        )
        .await?;
    assert_eq!(res.rows.len(), 2);
    assert!(cache.get(&verdict_key).await?.is_none());
    assert!(cache.get(&gen_key).await?.is_some());

    let (has_pm, read_at): (Option<bool>, Option<chrono::DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt" FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(has_pm, Some(true));
    assert!(read_at.is_some());

    // 4. Delete BillingPaymentMethod detaches pm_h2 at Stripe!
    let pm2_id = res
        .rows
        .iter()
        .find(|r| {
            r.get("paymentProviderPaymentMethodId")
                .and_then(Value::as_str)
                == Some("pm_h2")
        })
        .and_then(|r| r.get("_id"))
        .and_then(Value::as_str)
        .ok_or("missing pm_h2 row")?
        .to_string();
    let mut del_q = Map::new();
    del_q.insert("_id".into(), Value::String(pm2_id));
    let mut root_with_tenant = InteractionProps::root();
    root_with_tenant.tenant_id = Some(project_id.to_string());
    let mut del_pm = DeleteBy::new(del_q, root_with_tenant.clone());
    del_pm.limit = 1;
    svc.delete_by(pm_table, del_pm).await?;
    assert!(mock
        .routes()
        .iter()
        .any(|r| r == "POST /payment_methods/pm_h2/detach"));

    // 5. BillingInvoice read: refreshes subscriptions (reactivating unpaid -> active since all paid!),
    //    resumes MonitorProbe.nextPingAt via ProjectsServedAgain, populates BillingInvoice rows, caches 5m!
    let read_inv_props = props_with_permission(project_id, "ReadInvoices");
    let inv_res = svc
        .find_by(
            inv_table,
            Map::new(),
            None,
            None,
            0,
            10,
            &read_inv_props,
            false,
        )
        .await?;
    assert_eq!(inv_res.rows.len(), 2);

    let of = |text: &str| Some(text.to_string());
    let new_ones = (of("sub_hooks_plan_2"), of("sub_hooks_metered_2"));
    let (plan, usage, plan_status, usage_status) = named_subscriptions(&pool, project_id).await?;
    assert_eq!((plan, usage), new_ones);
    assert_eq!((plan_status, usage_status), (of("active"), of("active")));
    let routes = mock.routes();
    for old in ["sub_hooks_plan", "sub_hooks_metered"] {
        assert!(routes.contains(&format!("DELETE /subscriptions/{old}")));
    }

    // The project is served again: its probe has the check that was put off to do now.
    assert_eq!(
        checks.due_and_told(&pool, cache.as_ref()).await?,
        SERVED_AGAIN
    );

    // Second read within 5m hits Valkey cache without hitting Stripe!
    let calls_before_cached = mock.calls().len();
    let cached_find = svc
        .find_by(
            inv_table,
            Map::new(),
            None,
            None,
            0,
            10,
            &read_inv_props,
            false,
        )
        .await?;
    assert_eq!(cached_find.rows.len(), 2);
    assert_eq!(mock.calls().len(), calls_before_cached);

    // Forget cache -> diff-based keepInvoices updates in_h1 and soft-deletes in_h2!
    PgBillingStore::forget_invoice_list_read(Some(cache.as_ref()), project_id).await;
    let inv_select = Map::from_iter([("invoiceNumber".to_string(), Value::Bool(true))]);
    let inv_res2 = svc
        .find_by(
            inv_table,
            Map::new(),
            Some(&inv_select),
            None,
            0,
            10,
            &read_inv_props,
            false,
        )
        .await?;
    assert_eq!(inv_res2.rows.len(), 1);
    assert_eq!(
        inv_res2.rows[0]
            .get("invoiceNumber")
            .and_then(Value::as_str),
        Some("H-1B")
    );

    // 6. TeamMember & Monitor write hooks enqueue durable background jobs in `ou_jobs` (#14240)!
    let u_id = Uuid::new_v4();
    let t0_id = Uuid::new_v4();
    let t_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'tm@h.test', 'tm-h')"#,
    )
    .bind(u_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $3, 'T0', 't0-h'), ($2, 1, $3, 'T', 't-h')"#)
        .bind(t0_id)
        .bind(t_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(t0_id)
        .bind(u_id)
        .execute(&pool)
        .await?;
    let mut tm_data = Map::new();
    tm_data.insert("projectId".into(), Value::String(project_id.to_string()));
    tm_data.insert("teamId".into(), Value::String(t_id.to_string()));
    tm_data.insert("userId".into(), Value::String(u_id.to_string()));
    let created_tm = svc
        .create(tm_table, tm_data, &root_with_tenant, Vec::new())
        .await?
        .record;
    let tm_row_id = created_tm
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no tm _id")?
        .to_string();

    let queued_seat_jobs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(TEAM_MEMBER_SEAT_SYNC_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(queued_seat_jobs, 1);

    // Clear queue and test delete hook enqueues TeamMember:SyncSubscriptionSeats too.
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let mut del_tm_q = Map::new();
    del_tm_q.insert("_id".into(), Value::String(tm_row_id));
    let mut del_tm = DeleteBy::new(del_tm_q, root_with_tenant.clone());
    del_tm.limit = 1;
    svc.delete_by(tm_table, del_tm).await?;
    let queued_seat_after_del: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(TEAM_MEMBER_SEAT_SYNC_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(queued_seat_after_del, 1);

    // Monitor create, update (isArchived), and delete enqueue ActiveMonitoring:ReportUsage!
    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let mut mon_data = Map::new();
    mon_data.insert("projectId".into(), Value::String(project_id.to_string()));
    mon_data.insert("name".into(), Value::String("HookMon".into()));
    mon_data.insert("monitorType".into(), Value::String("API".into()));
    mon_data.insert(
        "currentMonitorStatusId".into(),
        Value::String(mon_status_id.to_string()),
    );
    let created_mon = svc
        .create(mon_table, mon_data, &root_with_tenant, Vec::new())
        .await?
        .record;
    let mon_row_id = created_mon
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("no mon _id")?
        .to_string();
    let q1: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(ACTIVE_MONITOR_USAGE_REPORT_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(q1, 1);

    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let mut mon_q = Map::new();
    mon_q.insert("_id".into(), Value::String(mon_row_id.clone()));
    let mut mon_upd = Map::new();
    mon_upd.insert("isArchived".into(), Value::Bool(true));
    let mut upd_mon = UpdateBy::new(mon_q.clone(), mon_upd, root_with_tenant.clone());
    upd_mon.limit = 1;
    svc.update_by(mon_table, upd_mon).await?;
    let q2: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(ACTIVE_MONITOR_USAGE_REPORT_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(q2, 1);

    sqlx::query("DELETE FROM ou_jobs").execute(&pool).await?;
    let mut del_mon = DeleteBy::new(mon_q, root_with_tenant.clone());
    del_mon.limit = 1;
    svc.delete_by(mon_table, del_mon).await?;
    let q3: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM ou_jobs WHERE payload->>'jobName' = $1"#)
            .bind(ACTIVE_MONITOR_USAGE_REPORT_JOB)
            .fetch_one(&pool)
            .await?;
    assert_eq!(q3, 1);

    // 7. Billing disabled refusal on hooks matches Node's exact refusal message.
    runtime_cell.set(BillingHookRuntime {
        is_billing_enabled: false,
        pool: Some(pool.clone()),
        provider: None,
        cache: None,
        semaphore: Arc::new(Semaphore::in_process()),
        plans: SubscriptionPlans::default(),
        ..BillingHookRuntime::default()
    });
    assert!(matches!(
        svc.find_by(pm_table, Map::new(), None, None, 0, 10, &read_pm_props, false).await,
        Err(DbError::BadData(msg)) if msg == "Billing is not enabled for this server."
    ));
    assert!(matches!(
        svc.find_by(inv_table, Map::new(), None, None, 0, 10, &read_inv_props, false).await,
        Err(DbError::BadData(msg)) if msg == "Billing is not enabled for this server."
    ));

    // Clean up our Valkey keys.
    let _ = cache.delete(&verdict_key).await;
    let _ = cache.delete(&gen_key).await;
    let _ = cache
        .delete(&PgBillingStore::invoice_list_read_key(project_id))
        .await;
    Ok(())
}

#[tokio::test]
async fn custom_billing_post_routes_and_enhanced_webhooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (cache, semaphore) = connect_cache().await;

    let project_id = insert_project(
        &pool,
        "Routes Proj",
        Some("cus_routes"),
        Some("price_free_m"),
        Some("sub_routes_plan"),
        Some("sub_routes_met"),
        Some("past_due"),
        Some("active"),
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "financeAccountingEmail" = 'finance@routes.test' WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let no_cust_id =
        insert_project(&pool, "NoCust", None, None, None, None, None, None, None).await?;

    let ids = Identities::new();
    let p_str = ids.known_project(&project_id.to_string());
    let nc_str = ids.known_project(&no_cust_id.to_string());
    let missing_str = ids.known_project(&Uuid::new_v4().to_string());

    let owner = ids.member(p_str, &["ProjectOwner"])?;
    let viewer = ids.member(p_str, &["BillingViewer"])?;
    let no_cust_owner = ids.member(nc_str, &["ProjectOwner"])?;
    let missing_owner = ids.member(missing_str, &["ProjectOwner"])?;

    let mock = MockStripe::default();
    mock.on(
        "POST /setup_intents",
        vec![reply(200, json!({ "client_secret": "seti_routes_1" }))],
    );
    mock.on(
        "GET /payment_methods/pm_def",
        vec![reply(
            200,
            json!({ "id": "pm_def", "customer": "cus_routes" }),
        )],
    );
    mock.on(
        "POST /customers/cus_routes",
        vec![reply(200, json!({ "id": "cus_routes" }))],
    );
    mock.on("GET /customers/cus_routes", vec![
        // set-default -> sync pins:
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        // pay_invoice_with_options (paid): get_payment_methods + sync:
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        // pay_invoice (open + processing):
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        // pay_invoice (open + requires_action):
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        // pay_invoice (failed -> recovery to requires_action with secret, without secret, processing, paid, declined):
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        reply(200, json!({ "id": "cus_routes", "invoice_settings": { "default_payment_method": "pm_def" } })),
        // invoice.finalized webhook -> should_send_invoices_by_email:
        reply(200, json!({ "id": "cus_routes", "metadata": { "send_invoices_by_email": "true" } })),
    ]);
    mock.on(
        "GET /subscriptions",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on("GET /subscriptions/sub_routes_plan", vec![
        reply(200, json!({ "id": "sub_routes_plan", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_plan", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_plan", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_plan", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_plan", "status": "past_due", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_plan", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
    ]);
    mock.on("GET /subscriptions/sub_routes_met", vec![
        reply(200, json!({ "id": "sub_routes_met", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_met", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_met", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_met", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_routes_met", "status": "active", "customer": "cus_routes", "items": { "data": [] } })),
    ]);

    // Payment methods for pay_invoice_with_options calls + webhook refresh.
    let mut pm_replies = Vec::new();
    for _ in 0..8 {
        pm_replies.push(list(
            json!([{ "id": "pm_def", "card": { "brand": "visa", "last4": "4242" } }]),
            false,
        ));
        pm_replies.push(list(json!([]), false));
        pm_replies.push(list(json!([]), false));
        pm_replies.push(list(json!([]), false));
    }
    // webhook payment_method.attached -> has_payment_methods -> true:
    pm_replies.push(list(
        json!([{ "id": "pm_def", "card": { "brand": "visa", "last4": "4242" } }]),
        false,
    ));
    // pay-as-you-go-status -> has_payment_methods -> true:
    pm_replies.push(list(
        json!([{ "id": "pm_def", "card": { "brand": "visa", "last4": "4242" } }]),
        false,
    ));
    mock.on("GET /payment_methods", pm_replies);

    // Invoice mocks for POST /billing-invoices/pay scenarios:
    mock.on(
        "GET /invoices/in_other",
        vec![reply(
            200,
            json!({ "id": "in_other", "customer": "cus_someone_else", "status": "open" }),
        )],
    );
    mock.on(
        "GET /invoices/in_ok",
        vec![reply(
            200,
            json!({ "id": "in_ok", "customer": "cus_routes", "status": "open" }),
        )],
    );
    mock.on(
        "POST /invoices/in_ok/pay",
        vec![reply(200, json!({ "id": "in_ok", "status": "paid" }))],
    );

    mock.on("GET /invoices/in_proc", vec![
        reply(200, json!({ "id": "in_proc", "customer": "cus_routes", "status": "open", "payment_intent": "pi_proc" })),
        reply(200, json!({ "id": "in_proc", "customer": "cus_routes", "status": "open", "payment_intent": "pi_proc" })),
    ]);
    mock.on(
        "POST /invoices/in_proc/pay",
        vec![reply(200, json!({ "id": "in_proc", "status": "open" }))],
    );
    mock.on(
        "GET /payment_intents/pi_proc",
        vec![reply(
            200,
            json!({ "id": "pi_proc", "status": "processing" }),
        )],
    );

    mock.on("GET /invoices/in_3ds", vec![
        reply(200, json!({ "id": "in_3ds", "customer": "cus_routes", "status": "open", "payment_intent": "pi_3ds" })),
        reply(200, json!({ "id": "in_3ds", "customer": "cus_routes", "status": "open", "payment_intent": "pi_3ds" })),
    ]);
    mock.on(
        "POST /invoices/in_3ds/pay",
        vec![reply(200, json!({ "id": "in_3ds", "status": "open" }))],
    );
    mock.on(
        "GET /payment_intents/pi_3ds",
        vec![reply(
            200,
            json!({ "id": "pi_3ds", "status": "requires_action", "client_secret": "sec_3ds" }),
        )],
    );

    // Failed pay -> recovery: requires_action with secret, requires_action without secret, succeeded, pending refusal, declined!
    mock.on("GET /invoices/in_f_3ds", vec![
        reply(200, json!({ "id": "in_f_3ds", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_3ds" })),
        reply(200, json!({ "id": "in_f_3ds", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_3ds" })),
    ]);
    mock.on(
        "POST /invoices/in_f_3ds/pay",
        vec![refusal(
            402,
            "card_error",
            Some("authentication_required"),
            "Auth needed",
        )],
    );
    mock.on(
        "GET /payment_intents/pi_f_3ds",
        vec![reply(
            200,
            json!({ "id": "pi_f_3ds", "status": "requires_action", "client_secret": "sec_f_3ds" }),
        )],
    );

    mock.on("GET /invoices/in_f_nosec", vec![
        reply(200, json!({ "id": "in_f_nosec", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_nosec" })),
        reply(200, json!({ "id": "in_f_nosec", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_nosec" })),
    ]);
    mock.on(
        "POST /invoices/in_f_nosec/pay",
        vec![refusal(
            402,
            "card_error",
            Some("authentication_required"),
            "Auth needed",
        )],
    );
    mock.on(
        "GET /payment_intents/pi_f_nosec",
        vec![reply(
            200,
            json!({ "id": "pi_f_nosec", "status": "requires_action" }),
        )],
    );

    mock.on("GET /invoices/in_f_succ", vec![
        reply(200, json!({ "id": "in_f_succ", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_succ" })),
        reply(200, json!({ "id": "in_f_succ", "customer": "cus_routes", "status": "open", "payment_intent": "pi_f_succ" })),
    ]);
    mock.on(
        "POST /invoices/in_f_succ/pay",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "Already succeeded",
        )],
    );
    mock.on(
        "GET /payment_intents/pi_f_succ",
        vec![reply(
            200,
            json!({ "id": "pi_f_succ", "status": "succeeded" }),
        )],
    );

    mock.on(
        "GET /invoices/in_f_pend",
        vec![
            reply(
                200,
                json!({ "id": "in_f_pend", "customer": "cus_routes", "status": "open" }),
            ),
            reply(
                200,
                json!({ "id": "in_f_pend", "customer": "cus_routes", "status": "open" }),
            ),
        ],
    );
    mock.on(
        "POST /invoices/in_f_pend/pay",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "A payment is already being processed.",
        )],
    );

    mock.on(
        "GET /invoices/in_f_decl",
        vec![
            reply(
                200,
                json!({ "id": "in_f_decl", "customer": "cus_routes", "status": "open" }),
            ),
            reply(
                200,
                json!({ "id": "in_f_decl", "customer": "cus_routes", "status": "open" }),
            ),
        ],
    );
    mock.on(
        "POST /invoices/in_f_decl/pay",
        vec![refusal(
            402,
            "card_error",
            Some("card_declined"),
            "Your card was declined.",
        )],
    );

    // Webhook SubscriptionStatusSync unpaid invoice check:
    mock.on("GET /invoices", vec![
        list(json!([{ "id": "in_unpaid", "status": "open", "amount_due": 1000, "currency": "usd", "customer": "cus_routes" }]), false),
    ]);

    let base = mock.serve().await?;
    let provider: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_routes", Some(base))?.with_retry_scale_ms(1));
    let mailer = Arc::new(RecordingMailer::default());
    let marketing = Arc::new(RecordingMarketingSink::default());
    let secret = "whsec_routes_test";

    let state = Arc::new(
        PgBillingApiState::new(
            true,
            secret,
            Some(Arc::clone(&provider)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_cache(Some(cache.clone()))
        .with_semaphore(Arc::clone(&semaphore))
        .with_plans(test_plans())
        .with_mailer(Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>))
        .with_marketing_events(Arc::clone(&marketing) as Arc<dyn MarketingEventSink>)
        .with_dashboard_url("https://app.oneuptime.test"),
    );
    let app = build_pg_billing_router(state, ids.auth());

    // 1. POST /billing-payment-methods/setup: unauth, body projectId, wrong perm, missing proj, missing cust, happy path.
    assert_eq!(
        send(&app, "POST", "/billing-payment-methods/setup", &[], None)
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (st, val) = send(
        &app,
        "POST",
        "/billing-payment-methods/setup",
        &[owner, tenant(p_str)],
        Some(br#"{"projectId":"x"}"#.to_vec()),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(val["error"]
        .as_str()
        .unwrap_or_default()
        .contains("tenantid header"));
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-payment-methods/setup",
            &[viewer, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-payment-methods/setup",
            &[missing_owner, tenant(missing_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-payment-methods/setup",
            &[no_cust_owner, tenant(nc_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, val) = send(
        &app,
        "POST",
        "/billing-payment-methods/setup",
        &[owner, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(val["setupIntent"], "seti_routes_1");

    // 2. POST /billing-payment-methods/set-default: missing pm id, wrong perm, happy path + Valkey invalidation.
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-payment-methods/set-default",
            &[viewer, tenant(p_str)],
            Some(br#"{"data":{"paymentProviderPaymentMethodId":"pm_def"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-payment-methods/set-default",
            &[owner, tenant(p_str)],
            Some(br#"{"data":{}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, _) = send(
        &app,
        "POST",
        "/billing-payment-methods/set-default",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderPaymentMethodId":"pm_def"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. POST /billing-invoices/pay: perm refusal, missing id, cross-project refusal, paid, processing, 3DS, failed recoveries!
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-invoices/pay",
            &[viewer, tenant(p_str)],
            Some(br#"{"data":{"paymentProviderInvoiceId":"in_ok"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(p_str)],
            Some(br#"{"data":{}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(p_str)],
            Some(br#"{"data":{"paymentProviderInvoiceId":"in_other"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_ok"}}"#.to_vec()),
    )
    .await?;
    assert_eq!((st, val["status"].as_str()), (StatusCode::OK, Some("paid")));

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_proc"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(
        (st, val["paymentProcessing"].as_bool()),
        (StatusCode::OK, Some(true))
    );

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_3ds"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(
        (st, val["clientSecret"].as_str()),
        (StatusCode::OK, Some("sec_3ds"))
    );

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_f_3ds"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(
        (st, val["clientSecret"].as_str()),
        (StatusCode::OK, Some("sec_f_3ds"))
    );

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_f_nosec"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(val["error"]
        .as_str()
        .unwrap_or_default()
        .contains("confirmed with your bank"));

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_f_succ"}}"#.to_vec()),
    )
    .await?;
    assert_eq!((st, val["status"].as_str()), (StatusCode::OK, Some("paid")));

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_f_pend"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(
        (st, val["paymentProcessing"].as_bool()),
        (StatusCode::OK, Some(true))
    );

    let (st, val) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(p_str)],
        Some(br#"{"data":{"paymentProviderInvoiceId":"in_f_decl"}}"#.to_vec()),
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert!(val["error"]
        .as_str()
        .unwrap_or_default()
        .contains("Your payment could not be completed: Your card was declined."));

    // 4. Webhooks: SubscriptionStatusSync (past_due + unpaid invoice), payment_method.attached (refresh + Valkey),
    //    invoice.finalized (Invoice.hbs email to finance@routes.test), and marketing events (invoice.paid + sub deleted + sub unpaid)!
    let now_ts = Utc::now().timestamp();
    let send_webhook = |payload: Value| {
        let app = app.clone();
        async move {
            let body = serde_json::to_vec(&payload)?;
            let sig = sign_stripe_webhook_payload(&body, secret, now_ts)?;
            let sig_ref: &'static str = Box::leak(sig.into_boxed_str());
            send(
                &app,
                "POST",
                "/billing/webhook",
                &[("stripe-signature", sig_ref)],
                Some(body),
            )
            .await
        }
    };

    assert_eq!(
        send_webhook(json!({
            "id": "evt_sub_pastdue",
            "type": "customer.subscription.updated",
            "data": { "object": { "id": "sub_routes_plan", "status": "unpaid", "customer": "cus_routes" } }
        })).await?.0,
        StatusCode::OK
    );
    let stored_st: String = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_st, "past_due");

    let ignored_before = ou_runtime::app_metrics::access::BILLING_WEBHOOK_COUNT.sum_of(&[
        ("billing.event.type", "customer.subscription.updated"),
        ("outcome", "ignored"),
    ]);
    assert_eq!(
        send_webhook(json!({
            "id": "evt_sub_unknown",
            "type": "customer.subscription.updated",
            "data": { "object": { "id": "sub_unknown_none", "status": "active", "customer": "cus_unknown_none" } }
        }))
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        ou_runtime::app_metrics::access::BILLING_WEBHOOK_COUNT.sum_of(&[
            ("billing.event.type", "customer.subscription.updated"),
            ("outcome", "ignored"),
        ]),
        ignored_before + 1.0
    );

    assert_eq!(
        send_webhook(json!({
            "id": "evt_inv_paid",
            "type": "invoice.paid",
            "data": { "object": { "id": "in_paid_evt", "customer": "cus_routes", "amount_paid": 4900, "currency": "usd", "subscription": "sub_routes_plan" } }
        })).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send_webhook(json!({
            "id": "evt_pm_att",
            "type": "payment_method.attached",
            "data": { "object": { "id": "pm_def", "customer": "cus_routes", "type": "card", "card": { "last4": "4242" } } }
        })).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        send_webhook(json!({
            "id": "evt_inv_fin",
            "type": "invoice.finalized",
            "data": { "object": {
                "id": "in_fin_1", "number": "FIN-1", "customer": "cus_routes",
                "amount_due": 9900, "currency": "usd", "created": 1_700_000_000,
                "invoice_pdf": "https://stripe.test/fin1.pdf"
            } }
        }))
        .await?
        .0,
        StatusCode::OK
    );
    let fin_emails = mailer.take();
    assert_eq!(fin_emails.len(), 1);
    assert_eq!(fin_emails[0].recipient, "finance@routes.test");
    assert_eq!(fin_emails[0].template, "Invoice.hbs");

    let mk_events = marketing.take();
    assert!(mk_events.iter().any(|e| matches!(e, BillingMarketingEvent::InvoicePaid { invoice_id, .. } if invoice_id == "in_paid_evt")));
    assert!(mk_events.iter().any(|e| matches!(e, BillingMarketingEvent::SubscriptionEnded { reason, .. } if reason == "payment_failed")));

    // Derive marketing event for deleted + ignored statuses.
    let del_ev = StripeWebhookEvent {
        id: "e1".into(),
        event_type: "customer.subscription.deleted".into(),
        data: json!({ "object": { "id": "sub_x", "status": "canceled" } }),
    };
    assert!(matches!(
        derive_marketing_event(&del_ev, Some(project_id)),
        Some(BillingMarketingEvent::SubscriptionEnded { reason, .. }) if reason == "canceled"
    ));

    // 5. GET /billing/pay-as-you-go-status (billing on -> true after payment_method.attached, AND billing off -> true!).
    let (st, val) = send(
        &app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[owner, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(
        (st, val["isAllowed"].as_bool()),
        (StatusCode::OK, Some(true))
    );

    let disabled_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(
            false,
            "",
            None,
            Arc::new(PgBillingStore::new(pool.clone())),
        )),
        ids.auth(),
    );
    let (st, val) = send(
        &disabled_app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[owner, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(
        (st, val["isAllowed"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    assert_eq!(
        send(
            &disabled_app,
            "POST",
            "/billing-payment-methods/setup",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &disabled_app,
            "POST",
            "/billing-payment-methods/set-default",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &disabled_app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    let _ = cache
        .delete(&PgPayAsYouGoService::verdict_key(project_id))
        .await;
    let _ = cache
        .delete(&PgPayAsYouGoService::generation_key(project_id))
        .await;
    Ok(())
}

#[tokio::test]
async fn all_seven_billing_worker_jobs_match_node_parity() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (cache, semaphore) = connect_cache().await;
    let _ = cache.delete(SUBSCRIPTION_STATUS_PASS_KEY).await;
    let _ = cache.delete(METERED_REPORT_PASS_KEY).await;

    let now = Utc::now();
    // Paid Growth project with active monitor, unreported telemetry usage ($2.50 Logs), drifted seats, overdue status!
    let p_paid = insert_project(
        &pool,
        "Paid Jobs Proj",
        Some("cus_jobs"),
        Some("price_growth_m"),
        Some("sub_jobs_plan"),
        Some("sub_jobs_metered"),
        Some("past_due"),
        Some("active"),
        None,
    )
    .await?;
    // Marketplace project should be skipped by subscription status pass & metered report pass!
    let p_mp = insert_project(
        &pool,
        "MP Jobs Proj",
        Some("cus_mp"),
        Some("price_growth_m"),
        Some("sub_mp_plan"),
        Some("sub_mp_metered"),
        Some("active"),
        Some("active"),
        Some("aws"),
    )
    .await?;

    // Owner + TeamMember (2 unique users, stored seats = NULL -> drifted!).
    let u1 = Uuid::new_v4();
    let u2 = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'owner1@jobs.test', 'o1-jobs'), ($2, 1, 'dev2@jobs.test', 'd2-jobs')"#)
        .bind(u1)
        .bind(u2)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'owners-jobs')"#)
        .bind(team_id)
        .bind(p_paid)
        .execute(&pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, $4, true), ($5, 1, $2, $3, $6, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_paid)
    .bind(team_id)
    .bind(u1)
    .bind(Uuid::new_v4())
    .bind(u2)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_paid)
    .bind(team_id)
    .execute(&pool)
    .await?;

    // Active monitor + unreported Logs TelemetryUsageBilling ($2.50 = 250 cents) + sub-$1 Traces ($0.50, skipped!).
    let paid_mon_status = insert_monitor_status(&pool, p_paid).await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "disableActiveMonitoring", "isArchived")
           VALUES ($1, 1, $2, 'MonJobs', 'mon-jobs', 'API', $3, false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_paid)
    .bind(paid_mon_status)
    .execute(&pool)
    .await?;
    let logs_row_id = Uuid::new_v4();
    let small_row_id = Uuid::new_v4();
    let entity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $3, '01-01-2026', 'Logs', 25, 2.50, false, $4),
                  ($2, 1, $3, '01-01-2026', 'Traces', 5, 0.50, false, $4)"#,
    )
    .bind(logs_row_id)
    .bind(small_row_id)
    .bind(p_paid)
    .bind(entity_id)
    .execute(&pool)
    .await?;

    let mock = MockStripe::default();
    // 1) CheckSubscriptionStatus: cursor-missing recovery then active status for sub_jobs_plan + canceled for sub_mp_plan (skipped!)
    mock.on(
        "GET /subscriptions",
        vec![
            refusal(
                400,
                "invalid_request_error",
                Some("resource_missing"),
                "No such subscription: 'sub_gone'",
            ),
            list(
                json!([
                    { "id": "sub_jobs_plan", "status": "active" },
                    { "id": "sub_mp_plan", "status": "canceled" }
                ]),
                false,
            ),
        ],
    );
    mock.on("GET /subscriptions/sub_jobs_plan", vec![
        // CheckSubscriptionStatus re-read before CAS write:
        reply(200, json!({ "id": "sub_jobs_plan", "customer": "cus_jobs", "status": "active", "items": { "data": [{ "id": "si_seats", "price": { "id": "price_growth_m" }, "quantity": 1 }] } })),
        // UpdateTeamMembersIfNull -> change_quantity:
        reply(200, json!({ "id": "sub_jobs_plan", "customer": "cus_jobs", "status": "active", "items": { "data": [{ "id": "si_seats", "price": { "id": "price_growth_m" }, "quantity": 1 }] } })),
        // TeamMember:SyncSubscriptionSeats -> change_quantity:
        reply(200, json!({ "id": "sub_jobs_plan", "customer": "cus_jobs", "status": "active", "items": { "data": [{ "id": "si_seats", "price": { "id": "price_growth_m" }, "quantity": 2 }] } })),
    ]);
    mock.on(
        "POST /subscription_items/si_seats",
        vec![
            reply(200, json!({ "id": "si_seats" })),
            reply(200, json!({ "id": "si_seats" })),
        ],
    );
    // ActiveMonitoring:ReportUsage + MeteredPlan:ReportTelemetryMeteredPlan Stripe calls:
    let logs_test_price = BillingService::new(BillingSettings::new(true, "sk_test_jobs", ""), None)
        .metered_plan_price_id(ProductType::Logs)?;
    let mon_test_price = BillingService::new(BillingSettings::new(true, "sk_test_jobs", ""), None)
        .metered_plan_price_id(ProductType::ActiveMonitoring)?;
    mock.on(
        "GET /subscriptions/sub_jobs_metered",
        vec![
            reply(
                200,
                json!({
                    "id": "sub_jobs_metered",
                    "customer": "cus_jobs",
                    "status": "active",
                    "items": { "data": [
                        { "id": "si_mon", "price": { "id": mon_test_price } },
                        { "id": "si_logs", "price": { "id": logs_test_price } }
                    ] }
                }),
            ),
            reply(
                200,
                json!({
                    "id": "sub_jobs_metered",
                    "customer": "cus_jobs",
                    "status": "active",
                    "items": { "data": [
                        { "id": "si_mon", "price": { "id": mon_test_price } },
                        { "id": "si_logs", "price": { "id": logs_test_price } }
                    ] }
                }),
            ),
        ],
    );
    mock.on(
        "POST /subscription_items/si_mon/usage_records",
        vec![reply(200, json!({ "id": "ur_mon" }))],
    );
    mock.on(
        "POST /subscription_items/si_logs/usage_records",
        vec![reply(200, json!({ "id": "ur_logs" }))],
    );

    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_jobs", Some(base))?.with_retry_scale_ms(1));
    let mailer = Arc::new(RecordingMailer::default());

    let env = EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_jobs"),
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,2,14",
        ),
    ]);
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license_store = Arc::new(PgLicenseStore::new(pool.clone()));
    let license = Arc::new(LicenseProvider::new(
        license_store,
        TrustedLicenseKeyRing::default(),
    ));
    let session_lengths = Arc::new(SessionLengthProvider::new(Arc::new(
        PgSessionLengthStore::new(pool.clone()),
    )));
    let audit = Arc::new(PgAuditLogRecorder::new(
        pool.clone(),
        ch.clone(),
        Arc::clone(&license),
        true,
    ));
    let gov = Arc::new(PgGovernanceStore::new(
        pool.clone(),
        ch,
        Some(Arc::clone(&cache)),
    ));

    let job_ctx = Arc::new(
        EnterpriseJobContext::new(
            pool.clone(),
            None,
            env,
            license,
            session_lengths,
            audit,
            gov,
            Some(Arc::clone(&stripe)),
        )
        .with_cache(Some(cache.clone()))
        .with_semaphore(Arc::clone(&semaphore))
        .with_billing_mailer(Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>))
        .with_dashboard_url("https://app.oneuptime.test"),
    );
    let executor = EnterpriseJobExecutor::new(job_ctx);

    let run_job = |name: &'static str, payload: Value| {
        let executor = &executor;
        async move {
            let spec = enterprise_job_catalog()
                .iter()
                .find(|s| s.name == name)
                .ok_or_else(|| format!("missing job spec {name}"))?;
            let ctx = WorkerJobContext::new(name, spec.queue, payload, JobDeadline::none());
            executor
                .execute(spec, &ctx)
                .await
                .map_err(|e| e.to_string())
        }
    };

    // 1. SendDailyEmailsToOwnersIfSubscriptionIsOverdue (before CheckSubscriptionStatus flips past_due -> active!).
    let res = run_job(
        "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
        json!({}),
    )
    .await?;
    assert_eq!(res.records_processed, 1);
    let overdue_emails = mailer.take();
    assert_eq!(overdue_emails.len(), 2);
    assert!(overdue_emails
        .iter()
        .any(|m| m.recipient == "owner1@jobs.test"));
    assert!(overdue_emails
        .iter()
        .all(|m| m.template == "ProjectSubscriptionOverdue.hbs"));

    // 2. Seed stale Valkey cursor -> CheckSubscriptionStatus recovers from SubscriptionStatusCursorMissing,
    //    writes p_paid='active', skips marketplace p_mp, saves completed cursor, and skips 2nd run same day!
    cache
        .set(
            SUBSCRIPTION_STATUS_PASS_KEY,
            json!({
                "startedAt": now,
                "startingAfter": "sub_gone",
                "completedAt": null,
                "subscriptionsRead": 1,
                "statusesWritten": 0
            })
            .to_string(),
            std::time::Duration::from_secs(600),
        )
        .await?;
    let res = run_job("PaymentProvider:CheckSubscriptionStatus", json!({})).await?;
    assert_eq!(res.records_processed, 1);
    let (paid_st, mp_st): (String, String) = (
        sqlx::query_scalar(
            r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
        )
        .bind(p_paid)
        .fetch_one(&pool)
        .await?,
        sqlx::query_scalar(
            r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
        )
        .bind(p_mp)
        .fetch_one(&pool)
        .await?,
    );
    assert_eq!(paid_st, "active");
    assert_eq!(mp_st, "active"); // Marketplace project untouched!
                                 // Second run same UTC day is a no-op thanks to Valkey pass cursor!
    let res2 = run_job("PaymentProvider:CheckSubscriptionStatus", json!({})).await?;
    assert_eq!(res2.records_processed, 0);

    // 3. PopulatePlanNameInProject maps price_growth_m -> "Growth" (NOT raw price ID!).
    let res = run_job("PaymentProvider:PopulatePlanNameInProject", json!({})).await?;
    assert_eq!(res.records_processed, 2);
    let plan_name: String =
        sqlx::query_scalar(r#"SELECT "planName" FROM "Project" WHERE _id = $1"#)
            .bind(p_paid)
            .fetch_one(&pool)
            .await?;
    assert_eq!(plan_name, "Growth");

    // 4. UpdateTeamMembersIfNull runs SeatReconciliation drifted-seats SQL & calls Stripe change_quantity(2)!
    let res = run_job("PaymentProvider:UpdateTeamMembersIfNull", json!({})).await?;
    assert_eq!(res.records_processed, 1);
    let seats: i32 = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionSeats" FROM "Project" WHERE _id = $1"#,
    )
    .bind(p_paid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(seats, 2);

    // 5. TeamMember:SyncSubscriptionSeats syncs targeted project under lock!
    let res = run_job(
        "TeamMember:SyncSubscriptionSeats",
        json!({ "jobName": "TeamMember:SyncSubscriptionSeats", "data": { "projectId": p_paid.to_string() } }),
    )
    .await?;
    assert_eq!(res.records_processed, 1);

    // 6. ActiveMonitoring:ReportUsage reports count=1 to Stripe si_mon!
    let res = run_job(
        "ActiveMonitoring:ReportUsage",
        json!({ "jobName": "ActiveMonitoring:ReportUsage", "data": { "projectId": p_paid.to_string() } }),
    )
    .await?;
    assert_eq!(res.records_processed, 1);
    let reported_mon: i32 = sqlx::query_scalar(
        r#"SELECT "paymentProviderActiveMonitorsCount" FROM "Project" WHERE _id = $1"#,
    )
    .bind(p_paid)
    .fetch_one(&pool)
    .await?;
    assert_eq!(reported_mon, 1);

    // 7. MeteredPlan:ReportTelemetryMeteredPlan calls Stripe si_logs with quantity=250 & idempotency key = billingReportId,
    //    marks Logs row reported, leaves <$1 Traces row unreported, saves Valkey pass cursor!
    let res = run_job("MeteredPlan:ReportTelemetryMeteredPlan", json!({})).await?;
    assert_eq!(res.records_processed, 1);
    let (logs_rep, report_id): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "isReportedToBillingProvider", "billingReportId" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(logs_row_id)
    .fetch_one(&pool)
    .await?;
    assert!(logs_rep);
    assert!(report_id.is_some());
    let small_rep: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(small_row_id)
    .fetch_one(&pool)
    .await?;
    assert!(!small_rep);
    // Second run same day is a no-op thanks to Valkey pass cursor!
    let res2 = run_job("MeteredPlan:ReportTelemetryMeteredPlan", json!({})).await?;
    assert_eq!(res2.records_processed, 0);

    // Exercise PgPayAsYouGoService + PgMeteredPaymentCheck edge cases (reseller, cache hit, unknown customer).
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let payg = PgPayAsYouGoService::new(Arc::clone(&store), Some(cache.clone()), test_plans());
    assert!(format!("{payg:?}").contains("PgPayAsYouGoService"));
    let v1 = payg
        .evaluate_verdict(p_paid, true, Some(stripe.as_ref()), true, now)
        .await?;
    assert_eq!(v1, PaygVerdict::PaidPlan);
    // Cached hit!
    let v2 = payg.evaluate_verdict(p_paid, true, None, true, now).await?;
    assert_eq!(v2, PaygVerdict::PaidPlan);
    assert_eq!(
        payg.evaluate_verdict(p_paid, false, None, false, now)
            .await?,
        PaygVerdict::PaidPlan
    );
    assert_eq!(
        payg.evaluate_verdict(p_mp, true, None, false, now).await?,
        PaygVerdict::Marketplace
    );
    let check = PgMeteredPaymentCheck::new(&payg, stripe.as_ref(), now);
    assert!(format!("{check:?}").contains("PgMeteredPaymentCheck"));
    assert!(check
        .require_metered_subscription_payment("cus_unknown", None)
        .await
        .is_err());
    let auth = LiveUsageAuthorization::new(p_paid.to_string(), now.timestamp_millis());
    check
        .require_metered_subscription_payment("cus_jobs", Some(&auth))
        .await?;
    check
        .require_metered_subscription_payment("cus_jobs", None)
        .await?;

    let _ = cache.delete(SUBSCRIPTION_STATUS_PASS_KEY).await;
    let _ = cache.delete(METERED_REPORT_PASS_KEY).await;
    let _ = cache
        .delete(&PgPayAsYouGoService::verdict_key(p_paid))
        .await;
    let _ = cache.delete(&PgPayAsYouGoService::verdict_key(p_mp)).await;
    Ok(())
}

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

#[derive(Debug)]
struct CustomErrorProvider {
    err: BillingError,
    delay_ms: u64,
}

#[async_trait]
impl BillingProvider for CustomErrorProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(self.err.clone())
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<ou_billing::PlanSubscription, BillingError> {
        Err(self.err.clone())
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, BillingError> {
        Err(self.err.clone())
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Err(self.err.clone())
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<ou_billing::BillingSubscription, BillingError> {
        Err(self.err.clone())
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn pay_invoice(&self, _: &str) -> Result<ou_billing::InvoicePaymentResult, BillingError> {
        Err(self.err.clone())
    }
    async fn pay_invoice_with_options(
        &self,
        _: &str,
        _: &str,
        _: bool,
    ) -> Result<ou_billing::InvoicePaymentResult, BillingError> {
        Err(self.err.clone())
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(self.err.clone())
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Err(self.err.clone())
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(self.err.clone())
    }
    async fn get_subscription(
        &self,
        _: &str,
    ) -> Result<ou_billing::BillingSubscription, BillingError> {
        Err(self.err.clone())
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(self.err.clone())
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<ou_billing::SubscriptionStatusPage, BillingError> {
        Err(self.err.clone())
    }
    async fn get_payment_methods(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::PaymentMethod>, BillingError> {
        if self.delay_ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
        }
        Err(self.err.clone())
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Err(self.err.clone())
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(self.err.clone())
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(self.err.clone())
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<ou_billing::Invoice>, BillingError> {
        Err(self.err.clone())
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<ou_billing::Invoice, BillingError> {
        Err(self.err.clone())
    }
    async fn should_send_invoices_by_email(&self, _: &str) -> Result<bool, BillingError> {
        Err(self.err.clone())
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        _: InvoiceCharge<'_>,
        _: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        Err(self.err.clone())
    }
}

#[derive(Debug)]
struct ScriptedProvider {
    has_pm: bool,
    has_unpaid_invoice: bool,
    should_send_email: bool,
    fail_pin_sync: bool,
    payment_methods: Vec<ou_billing::PaymentMethod>,
    invoices_queue: Mutex<VecDeque<Result<ou_billing::Invoice, BillingError>>>,
    pay_queue: Mutex<VecDeque<Result<ou_billing::InvoicePaymentResult, BillingError>>>,
    pi_queue: Mutex<VecDeque<Result<ou_billing::PaymentIntentState, BillingError>>>,
    charge_err: Option<BillingError>,
    invalidate_payg: Option<(PgPayAsYouGoService, Uuid)>,
    mark_telemetry_reported: Option<(PgPool, Uuid)>,
    mutate_project_status: Option<(PgPool, Uuid, String)>,
    sub_status: SubscriptionStatus,
    list_subs_queue: Mutex<VecDeque<ou_billing::SubscriptionStatusPage>>,
}

impl ScriptedProvider {
    fn new() -> Self {
        Self {
            has_pm: true,
            has_unpaid_invoice: false,
            should_send_email: false,
            fail_pin_sync: true,
            payment_methods: vec![ou_billing::PaymentMethod {
                id: "pm_def".into(),
                payment_method_type: "card".into(),
                last4_digits: "4242".into(),
                is_default: true,
            }],
            invoices_queue: Mutex::new(VecDeque::new()),
            pay_queue: Mutex::new(VecDeque::new()),
            pi_queue: Mutex::new(VecDeque::new()),
            charge_err: Some(BillingError::BadData("non-stripe charge err".into())),
            invalidate_payg: None,
            mark_telemetry_reported: None,
            mutate_project_status: None,
            sub_status: SubscriptionStatus::Unpaid,
            list_subs_queue: Mutex::new(VecDeque::new()),
        }
    }
}

#[async_trait]
impl BillingProvider for ScriptedProvider {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_s".into())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Ok("seti_s".into())
    }
    async fn get_payment_methods(
        &self,
        _: &str,
    ) -> Result<Vec<ou_billing::PaymentMethod>, BillingError> {
        Ok(self.payment_methods.clone())
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        if let Some((ref payg, pid)) = self.invalidate_payg {
            payg.invalidate(pid).await;
        }
        if let Some((ref pool, row_id)) = self.mark_telemetry_reported {
            let _ = sqlx::query(
                r#"UPDATE "TelemetryUsageBilling" SET "isReportedToBillingProvider" = true WHERE _id = $1"#,
            )
            .bind(row_id)
            .execute(pool)
            .await;
        }
        Ok(self.has_pm)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        if self.fail_pin_sync {
            Err(BillingError::Api("pin sync boom".into()))
        } else {
            Ok(Vec::new())
        }
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<ou_billing::PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<ou_billing::BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(Vec::new())
    }
    async fn get_subscription(
        &self,
        id: &str,
    ) -> Result<ou_billing::BillingSubscription, BillingError> {
        Ok(ou_billing::BillingSubscription {
            id: id.into(),
            customer_id: "cus_s".into(),
            status: self.sub_status.as_str().to_string(),
            collection_method: Some("charge_automatically".into()),
            trial_end: None,
            items: Vec::new(),
        })
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        if let Some((ref pool, pid, ref status)) = self.mutate_project_status {
            let _ = sqlx::query(
                r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = $2 WHERE _id = $1"#,
            )
            .bind(pid)
            .bind(status)
            .execute(pool)
            .await;
        }
        Ok(self.sub_status.clone())
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<ou_billing::SubscriptionStatusPage, BillingError> {
        Ok(self
            .list_subs_queue
            .lock()
            .pop_front()
            .unwrap_or(ou_billing::SubscriptionStatusPage {
                subscriptions: Vec::new(),
                has_more: false,
            }))
    }
    async fn get_invoices(&self, cid: &str) -> Result<Vec<ou_billing::Invoice>, BillingError> {
        if self.has_unpaid_invoice {
            Ok(vec![ou_billing::Invoice {
                id: "in_unpaid_s".into(),
                amount: 1000,
                currency_code: "usd".into(),
                subscription_id: None,
                status: "open".into(),
                downloadable_link: "https://inv".into(),
                customer_id: cid.into(),
                invoice_date: Utc::now(),
                invoice_number: Some("INV-U".into()),
                payment_intent_id: None,
            }])
        } else {
            Ok(Vec::new())
        }
    }
    async fn get_invoice(&self, cid: &str, id: &str) -> Result<ou_billing::Invoice, BillingError> {
        self.invoices_queue.lock().pop_front().unwrap_or_else(|| {
            Ok(ou_billing::Invoice {
                id: id.into(),
                amount: 1000,
                currency_code: "usd".into(),
                subscription_id: None,
                status: "open".into(),
                downloadable_link: "https://inv".into(),
                customer_id: cid.into(),
                invoice_date: Utc::now(),
                invoice_number: Some("INV-S".into()),
                payment_intent_id: Some("pi_s".into()),
            })
        })
    }
    async fn pay_invoice(
        &self,
        id: &str,
    ) -> Result<ou_billing::InvoicePaymentResult, BillingError> {
        Ok(ou_billing::InvoicePaymentResult {
            invoice_id: id.into(),
            status: "paid".into(),
        })
    }
    async fn pay_invoice_with_options(
        &self,
        _: &str,
        id: &str,
        _: bool,
    ) -> Result<ou_billing::InvoicePaymentResult, BillingError> {
        self.pay_queue.lock().pop_front().unwrap_or_else(|| {
            Ok(ou_billing::InvoicePaymentResult {
                invoice_id: id.into(),
                status: "open".into(),
            })
        })
    }
    async fn get_payment_intent(
        &self,
        id: &str,
    ) -> Result<ou_billing::PaymentIntentState, BillingError> {
        self.pi_queue.lock().pop_front().unwrap_or_else(|| {
            Ok(ou_billing::PaymentIntentState {
                id: id.into(),
                status: "requires_payment_method".into(),
                client_secret: None,
                payment_method_id: None,
                last_payment_error_message: None,
            })
        })
    }
    async fn should_send_invoices_by_email(&self, _: &str) -> Result<bool, BillingError> {
        Ok(self.should_send_email)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Ok(())
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        match &self.charge_err {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }
    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        _: InvoiceCharge<'_>,
        _: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        match &self.charge_err {
            Some(e) => Err(e.clone()),
            None => Ok(()),
        }
    }
}

#[tokio::test]
async fn billing_edge_cases_and_full_branch_coverage() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let local_cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(128));
    let semaphore = Arc::new(Semaphore::in_process());
    let store = Arc::new(PgBillingStore::new(pool.clone()));

    // 1. Workers coverage: Debug, unknown job name, no-provider billing fallbacks!
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::new(pool.clone())),
        TrustedLicenseKeyRing::default(),
    ));
    let session_lengths = Arc::new(SessionLengthProvider::new(Arc::new(
        PgSessionLengthStore::new(pool.clone()),
    )));
    let audit = Arc::new(PgAuditLogRecorder::new(
        pool.clone(),
        ch.clone(),
        Arc::clone(&license),
        false,
    ));
    let gov = Arc::new(PgGovernanceStore::new(pool.clone(), ch, None));
    let job_ctx = Arc::new(EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::new(),
        license,
        session_lengths,
        audit,
        gov,
        None,
    ));
    assert!(format!("{job_ctx:?}").contains("EnterpriseJobContext"));
    let exec = EnterpriseJobExecutor::new(Arc::clone(&job_ctx));
    static UNKNOWN_SPEC: JobSpec = JobSpec {
        name: "Enterprise:UnknownJob",
        domain: JobDomain::EnterpriseBilling,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 60_000,
        allow_overlap: false,
        is_enterprise: true,
    };
    let wctx = WorkerJobContext::new(
        "Enterprise:UnknownJob",
        QueueName::Worker,
        json!({}),
        JobDeadline::none(),
    );
    assert!(exec.execute(&UNKNOWN_SPEC, &wctx).await.is_err());

    // Run provider=None fallbacks on billing jobs with BILLING_ENABLED=true AND verify
    // BILLING_ENABLED=false skips Cloud billing jobs!
    let cloud_job_ctx = Arc::new(EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
        job_ctx.license.clone(),
        job_ctx.session_lengths.clone(),
        job_ctx.audit_recorder.clone(),
        job_ctx.governance_store.clone(),
        None,
    ));
    let cloud_exec = EnterpriseJobExecutor::new(cloud_job_ctx);
    for name in [
        "ActiveMonitoring:ReportUsage",
        "MeteredPlan:ReportTelemetryMeteredPlan",
        "PaymentProvider:CheckSubscriptionStatus",
        "PaymentProvider:UpdateTeamMembersIfNull",
        "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
    ] {
        let spec = enterprise_job_catalog()
            .iter()
            .find(|s| s.name == name)
            .ok_or("missing spec")?;
        // A project in the job, as the billing hooks queue it: the run is for it alone.
        let payload =
            json!({ "jobName": name, "data": { "projectId": Uuid::new_v4().to_string() } });
        let ctx = WorkerJobContext::new(name, spec.queue, payload, JobDeadline::none());
        let _ = exec.execute(spec, &ctx).await?;
        let _ = cloud_exec.execute(spec, &ctx).await?;
    }

    // 2. Marketplace kinds azure/gcp/vercel + derive_marketing_event fallbacks.
    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe_raw =
        Arc::new(StripeBillingProvider::new("sk_test_edge", Some(base))?.with_retry_scale_ms(1));
    let ent = EnterpriseBillingProvider::new(Arc::clone(&stripe_raw), pool.clone(), None, "");
    for mp in ["azure", "gcp", "vercel"] {
        let pid = insert_project(
            &pool,
            mp,
            None,
            None,
            None,
            None,
            Some("active"),
            None,
            Some(mp),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription"
               (_id, version, "projectId", marketplace, "externalCustomerId", "externalSubscriptionId", status)
               VALUES ($1, 1, $2, $3, 'c', 's', 'active')"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(mp)
        .execute(&pool)
        .await?;
        let pid_s = pid.to_string();
        let _ = ent
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id: &pid_s,
                balance_type: MarketplaceBalanceType::Ai,
                amount_in_usd: 25.0,
                is_automatic: false,
            })
            .await?;
    }
    // Closed DB pool on record_marketplace_balance_recharge.
    let closed_ent =
        EnterpriseBillingProvider::new(Arc::clone(&stripe_raw), closed_pool().await, None, "");
    assert!(closed_ent
        .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
            project_id: &Uuid::new_v4().to_string(),
            balance_type: MarketplaceBalanceType::Ai,
            amount_in_usd: 25.0,
            is_automatic: false,
        })
        .await
        .is_err());

    assert!(matches!(
        derive_marketing_event(
            &StripeWebhookEvent {
                id: "e".into(),
                event_type: "invoice.paid".into(),
                data: json!({ "object": { "id": "in_due", "customer": "c", "amount_due": 500, "currency": "usd" } }),
            },
            None,
        ),
        Some(BillingMarketingEvent::InvoicePaid { amount, .. }) if (amount - 5.0).abs() < 0.001
    ));
    assert!(matches!(
        derive_marketing_event(
            &StripeWebhookEvent {
                id: "e".into(),
                event_type: "customer.subscription.deleted".into(),
                data: json!({ "object": { "id": "s", "status": "unpaid" } }),
            },
            None,
        ),
        Some(BillingMarketingEvent::SubscriptionEnded { reason, .. }) if reason == "payment_failed"
    ));
    assert!(derive_marketing_event(
        &StripeWebhookEvent {
            id: "e".into(),
            event_type: "customer.subscription.updated".into(),
            data: json!({ "object": { "id": "s", "status": "active" } }),
        },
        None,
    )
    .is_none());

    // 3. PgPayAsYouGoService full branch coverage (no cache, local cache, unknown customer, reseller,
    //    kept payment method true/false, DB fallback true/false, denial TTL, closed pool).
    let payg_no_cache = PgPayAsYouGoService::new(Arc::clone(&store), None, test_plans());
    payg_no_cache.invalidate(Uuid::new_v4()).await;
    let payg_local = PgPayAsYouGoService::new(
        Arc::clone(&store),
        Some(Arc::clone(&local_cache)),
        test_plans(),
    );
    let missing_pid = Uuid::new_v4();
    payg_local.invalidate(missing_pid).await;
    assert_eq!(
        payg_local
            .evaluate_verdict(missing_pid, true, None, true, now)
            .await?,
        PaygVerdict::None
    );
    assert!(
        !payg_local
            .refresh_kept_payment_method("cus_nobody", stripe_raw.as_ref(), now)
            .await?
    );

    // Reseller verdict:
    let reseller_id = Uuid::new_v4();
    let reseller_plan_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password) VALUES ($1, 1, 'r1', 'R1', 'Reseller 1', 'u', 'p')"#)
        .bind(reseller_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "ResellerPlan" (_id, version, "resellerId", "planId", name, "planType", description) VALUES ($1, 1, $2, 'rp1', 'RP1', 'Growth', 'Desc')"#)
        .bind(reseller_plan_id)
        .bind(reseller_id)
        .execute(&pool)
        .await?;
    let p_res = insert_project(
        &pool,
        "ResellerProj",
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = $2, "resellerPlanId" = $3 WHERE _id = $1"#)
        .bind(p_res)
        .bind(reseller_id)
        .bind(reseller_plan_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "PromoCode" (_id, version, "promoCodeId", "userEmail", "resellerId", "projectId", "isPromoCodeUsed") VALUES ($1, 1, 'RES1', 'r@test.local', $2, $3, true)"#)
        .bind(Uuid::new_v4())
        .bind(reseller_id)
        .bind(p_res)
        .execute(&pool)
        .await?;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_res, true, None, true, now)
            .await?,
        PaygVerdict::Reseller
    );

    // Kept payment method fresh (true & false) + DB fallback (BillingPaymentMethod row & none):
    let p_kept = insert_project(
        &pool,
        "KeptProj",
        Some("cus_kept"),
        Some("price_free_m"),
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    payg_local.keep_payment_method(p_kept, true, now).await?;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_kept, true, None, true, now)
            .await?,
        PaygVerdict::PaymentMethod
    );
    payg_local.invalidate(p_kept).await;
    // DB fallback with kept_has_pm = Some(true) and provider = None:
    assert_eq!(
        payg_local
            .evaluate_verdict(p_kept, true, None, false, now)
            .await?,
        PaygVerdict::PaymentMethod
    );
    payg_local
        .keep_payment_method(p_kept, false, now + ChronoDuration::seconds(5))
        .await?;
    payg_local.invalidate(p_kept).await;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_kept, true, None, true, now + ChronoDuration::seconds(5))
            .await?,
        PaygVerdict::None
    );
    payg_local.invalidate(p_kept).await;
    // With BillingPaymentMethod row & provider = None -> PaymentMethod; after detach -> None:
    store
        .upsert_payment_method(p_kept, "cus_kept", "pm_k1", "card", "4242", true, now)
        .await?;
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderHasPaymentMethod" = false WHERE _id = $1"#)
        .bind(p_kept)
        .execute(&pool)
        .await?;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_kept, true, None, false, now)
            .await?,
        PaygVerdict::PaymentMethod
    );
    store.detach_payment_method("pm_k1", now).await?;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_kept, true, None, false, now)
            .await?,
        PaygVerdict::None
    );

    // PgMeteredPaymentCheck closed pool + unauthorized project:
    let closed_store = Arc::new(PgBillingStore::new(closed_pool().await));
    let closed_payg = PgPayAsYouGoService::new(Arc::clone(&closed_store), None, test_plans());
    let closed_check = PgMeteredPaymentCheck::new(&closed_payg, stripe_raw.as_ref(), now);
    assert!(closed_check
        .require_metered_subscription_payment("cus_x", None)
        .await
        .is_err());

    // 4. keep_invoices duplicate + unchanged + all diffs,
    //    refresh_subscription_status edge cases (missing project, marketplace, missing cust, no sub IDs, unpaid invoice, closed pool).
    let p_inv = insert_project(
        &pool,
        "InvDiff",
        Some("cus_idiff"),
        None,
        None,
        None,
        Some("past_due"),
        None,
        None,
    )
    .await?;
    // Seed 2 duplicate rows for same invoice_id:
    for _ in 0..2 {
        sqlx::query(
            r#"INSERT INTO "BillingInvoice"
               (_id, version, "projectId", amount, "currencyCode", "downloadableLink", status,
                "paymentProviderCustomerId", "paymentProviderSubscriptionId", "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber")
               VALUES ($1, 1, $2, 1000, 'usd', 'https://a', 'open', 'cus_idiff', 'sub_1', 'in_dup', $3, 'N1')"#,
        )
        .bind(Uuid::new_v4())
        .bind(p_inv)
        .bind(now)
        .execute(&pool)
        .await?;
    }
    let inv_same = ou_billing::Invoice {
        id: "in_dup".into(),
        amount: 1000,
        currency_code: "usd".into(),
        subscription_id: Some("sub_1".into()),
        status: "open".into(),
        downloadable_link: "https://a".into(),
        customer_id: "cus_idiff".into(),
        invoice_date: now,
        invoice_number: Some("N1".into()),
        payment_intent_id: None,
    };
    let s1 = store
        .keep_invoices(p_inv, std::slice::from_ref(&inv_same))
        .await?;
    assert_eq!((s1.inserted, s1.updated, s1.deleted), (0, 0, 1));
    let mut inv_diff = inv_same.clone();
    inv_diff.invoice_number = Some("N2".into());
    let s2 = store.keep_invoices(p_inv, &[inv_diff]).await?;
    assert_eq!((s2.inserted, s2.updated, s2.deleted), (0, 1, 0));

    // refresh_subscription_status edge cases:
    assert!(closed_store
        .refresh_subscription_status(p_inv, stripe_raw.as_ref(), &semaphore, now)
        .await
        .is_err());
    assert!(matches!(
        store.refresh_subscription_status(Uuid::new_v4(), stripe_raw.as_ref(), &semaphore, now).await,
        Err(BillingError::BadData(m)) if m == "Project not found"
    ));
    let p_mp2 = insert_project(
        &pool,
        "MP2",
        None,
        None,
        None,
        None,
        None,
        None,
        Some("aws"),
    )
    .await?;
    store
        .refresh_subscription_status(p_mp2, stripe_raw.as_ref(), &semaphore, now)
        .await?;
    let p_noc = insert_project(&pool, "NoC", None, None, None, None, None, None, None).await?;
    assert!(matches!(
        store.refresh_subscription_status(p_noc, stripe_raw.as_ref(), &semaphore, now).await,
        Err(BillingError::BadData(m)) if m == "Payment provider customer id not found."
    ));
    // Project with customer_id but no sub IDs -> Ok without Stripe calls.
    store
        .refresh_subscription_status(p_inv, stripe_raw.as_ref(), &semaphore, now)
        .await?;
    // Invoice list freshness helpers with cache = None:
    assert!(!PgBillingStore::was_invoice_list_read_recently(None, p_inv).await);
    PgBillingStore::remember_invoice_list_read(None, p_inv, now).await;
    PgBillingStore::forget_invoice_list_read(None, p_inv).await;

    // 5. SubscriptionStatusSync & CheckSubscriptionStatus edge cases (metered sub, multi-page,
    //    inactive with unpaid vs paid, re-read unchanged, unknown plan in PopulatePlanNameInProject,
    //    empty plans in reconcile_drifted_seats, failing overdue mailer, telemetry claim release & unknown outcome).
    let p_met = insert_project(
        &pool,
        "MetSync",
        Some("cus_metsync"),
        Some("price_unknown_xyz"),
        Some("sub_ms_plan"),
        Some("sub_ms_met"),
        Some("active"),
        Some("active"),
        None,
    )
    .await?;
    let p_nocust_sub = insert_project(
        &pool,
        "NoCustSub",
        None,
        None,
        Some("sub_nocust"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    let _ = p_nocust_sub;

    let m2 = MockStripe::default();
    m2.on("GET /subscriptions/sub_ms_met", vec![
        reply(200, json!({ "id": "sub_ms_met", "status": "unpaid", "customer": "cus_metsync", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_ms_met", "status": "active", "customer": "cus_metsync", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_ms_met", "status": "unpaid", "customer": "cus_metsync", "items": { "data": [] } })),
    ]);
    m2.on("GET /subscriptions/sub_ms_plan", vec![
        reply(200, json!({ "id": "sub_ms_plan", "status": "unpaid", "customer": "cus_metsync", "items": { "data": [] } })),
        reply(200, json!({ "id": "sub_ms_plan", "status": "unpaid", "customer": "cus_metsync", "items": { "data": [] } })),
    ]);
    m2.on("GET /invoices", vec![
        list(json!([{ "id": "in_o1", "status": "open", "amount_due": 100, "currency": "usd", "customer": "cus_metsync" }]), false),
        list(json!([{ "id": "in_o1", "status": "open", "amount_due": 100, "currency": "usd", "customer": "cus_metsync" }]), false),
        list(json!([{ "id": "in_o1", "status": "open", "amount_due": 100, "currency": "usd", "customer": "cus_metsync" }]), false),
    ]);
    m2.on(
        "GET /subscriptions",
        vec![
            // Multi-page pass (page 1 has_more=true, page 2 has_more=false):
            list(
                json!([
                    { "id": "sub_ms_plan", "status": "unpaid" },
                    { "id": "sub_ms_met", "status": "unpaid" }
                ]),
                true,
            ),
            list(
                json!([
                    { "id": "sub_nocust", "status": "unpaid" }
                ]),
                false,
            ),
        ],
    );
    let b2 = m2.serve().await?;
    let s2_prov = StripeBillingProvider::new("sk_test_m2", Some(b2))?.with_retry_scale_ms(1);

    // Sync metered subscription via webhook event + empty/unknown events + already-settled invoice.paid:
    let r_met = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "e1".into(),
                event_type: "customer.subscription.updated".into(),
                data: json!({ "object": { "id": "sub_ms_met", "status": "unpaid" } }),
            },
            &s2_prov,
            now,
        )
        .await?;
    assert_eq!(r_met.statuses_written, 1);
    // Reset to active & check already-settled invoice.paid skips Stripe:
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderMeteredSubscriptionStatus" = 'active' WHERE _id = $1"#)
        .bind(p_met)
        .execute(&pool)
        .await?;
    let r_settled = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "e2".into(),
                event_type: "invoice.paid".into(),
                data: json!({ "object": { "id": "in_1", "customer": "cus_metsync" } }),
            },
            &s2_prov,
            now,
        )
        .await?;
    assert_eq!(r_settled.statuses_written, 0);
    // Missing id/customer & unknown event type & provider error swallowed:
    assert_eq!(
        store
            .sync_from_webhook_event(
                &StripeWebhookEvent {
                    id: "e".into(),
                    event_type: "customer.subscription.updated".into(),
                    data: json!({ "object": {} })
                },
                &s2_prov,
                now
            )
            .await?
            .subscriptions_found,
        0
    );
    assert_eq!(
        store
            .sync_from_webhook_event(
                &StripeWebhookEvent {
                    id: "e".into(),
                    event_type: "invoice.paid".into(),
                    data: json!({ "object": {} })
                },
                &s2_prov,
                now
            )
            .await?
            .subscriptions_found,
        0
    );
    assert_eq!(
        store
            .sync_from_webhook_event(
                &StripeWebhookEvent {
                    id: "e".into(),
                    event_type: "other".into(),
                    data: json!({})
                },
                &s2_prov,
                now
            )
            .await?
            .subscriptions_found,
        0
    );
    let err_prov = CustomErrorProvider {
        err: BillingError::ServiceUnavailable("down".into()),
        delay_ms: 0,
    };
    assert_eq!(
        store
            .sync_from_webhook_event(
                &StripeWebhookEvent {
                    id: "e".into(),
                    event_type: "customer.subscription.updated".into(),
                    data: json!({ "object": { "id": "sub_ms_met" } })
                },
                &err_prov,
                now
            )
            .await?
            .statuses_written,
        0
    );

    // Multi-page check_subscription_statuses_with_pass (cache=None + start_pass_when_done=true + provider error):
    assert!(
        store
            .check_subscription_statuses_with_pass(
                Some(&s2_prov),
                None,
                now,
                true,
                SUBSCRIPTION_STATUS_RUN_BUDGET,
                &JobDeadline::none()
            )
            .await?
            .statuses_written
            >= 1
    );
    assert!(store
        .check_subscription_statuses_with_pass(
            Some(&err_prov),
            None,
            now,
            true,
            SUBSCRIPTION_STATUS_RUN_BUDGET,
            &JobDeadline::none()
        )
        .await
        .is_err());

    // PopulatePlanNameInProject with unknown plan ID skipped + empty -> Free:
    let _ = store
        .populate_missing_plan_names_with_plans(&test_plans())
        .await?;
    // reconcile_drifted_seats with empty plans + Some(provider) (drifted=0 or synced):
    let _ = store
        .reconcile_drifted_seats(Some(&err_prov), &SubscriptionPlans::default(), &semaphore)
        .await;
    // send_overdue_subscription_emails with failing mailer:
    let u_ov = Uuid::new_v4();
    let t_ov = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'fail@ov.test', 'f-ov')"#,
    )
    .bind(u_ov)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'O', 'o-ov')"#).bind(t_ov).bind(p_met).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#).bind(Uuid::new_v4()).bind(p_met).bind(t_ov).bind(u_ov).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission") VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#).bind(Uuid::new_v4()).bind(p_met).bind(t_ov).execute(&pool).await?;
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderMeteredSubscriptionStatus" = 'past_due' WHERE _id = $1"#)
        .bind(p_met)
        .execute(&pool)
        .await?;
    let fail_mailer = RecordingMailer::default();
    *fail_mailer.fail.lock() = true;
    assert!(
        store
            .send_overdue_subscription_emails(Some(&fail_mailer), "https://app.test")
            .await?
            >= 1
    );
    let told: Option<i16> = sqlx::query_scalar(
        r#"SELECT "unpaidSubscriptionNotificationCount" FROM "Project" WHERE _id = $1"#,
    )
    .bind(p_met)
    .fetch_one(&pool)
    .await?;
    assert_eq!(told, Some(1));

    // 6. Telemetry metered plan failure paths: UsageWriteOutcomeUnknown keeps claim; other error releases claim!
    let p_tel = insert_project(
        &pool,
        "TelErr",
        Some("cus_telerr"),
        Some("price_growth_m"),
        None,
        Some("sub_te_m"),
        Some("active"),
        Some("active"),
        None,
    )
    .await?;
    let tel_row = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $2, '01-01-2026', 'Logs', 20, 2.00, false, $3)"#,
    )
    .bind(tel_row)
    .bind(p_tel)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    // First: non-unknown error -> claim is RELEASED!
    let bad_prov: Arc<dyn BillingProvider> = Arc::new(CustomErrorProvider {
        err: BillingError::BadData("bad".into()),
        delay_ms: 0,
    });
    let bs_bad = BillingService::new(BillingSettings::new(true, "sk_test_x", ""), Some(bad_prov));
    let _ = store
        .report_telemetry_metered_plan_with_provider(
            &bs_bad,
            &payg_local,
            None,
            &semaphore,
            now,
            true,
        )
        .await;
    let is_rep_after_400: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(tel_row)
    .fetch_one(&pool)
    .await?;
    assert!(!is_rep_after_400);
    // Second: UsageWriteOutcomeUnknown -> claim STAYS HELD!
    let unk_prov: Arc<dyn BillingProvider> = Arc::new(CustomErrorProvider {
        err: BillingError::UsageWriteOutcomeUnknown("500".into()),
        delay_ms: 0,
    });
    let bs_unk = BillingService::new(BillingSettings::new(true, "sk_test_x", ""), Some(unk_prov));
    let _ = store
        .report_telemetry_metered_plan_with_provider(
            &bs_unk,
            &payg_local,
            Some(local_cache.as_ref()),
            &semaphore,
            now,
            true,
        )
        .await;
    let is_rep_after_500: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(tel_row)
    .fetch_one(&pool)
    .await?;
    assert!(is_rep_after_500);
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionId" = 'sub_te_p' WHERE _id = $1"#,
    )
    .bind(p_tel)
    .execute(&pool)
    .await?;

    // 7. BillingHooks edge cases: single-flight concurrent waiters, 10m throttle skip + reset,
    //    billing_to_db_error all variants, root read, count_by ignore_hooks, missing pool/project/cust,
    //    TeamMember/Monitor billing-off & non-active update & dropped ou_jobs table!
    let cell = Arc::new(BillingHookRuntimeCell::default());
    let pm_hooks = Arc::new(BillingPaymentMethodHooks::new(Arc::clone(&cell)));
    pm_hooks.reset_subscription_sync_throttle();
    let mut reg = PgHookRegistry::new();
    reg.register(
        BILLING_PAYMENT_METHOD_TABLE,
        Arc::clone(&pm_hooks) as Arc<dyn ou_db_pg::ModelHooks>,
    )?;
    reg.register(
        BILLING_INVOICE_TABLE,
        Arc::new(BillingInvoiceHooks::new(Arc::clone(&cell))),
    )?;
    reg.register(
        TEAM_MEMBER_TABLE,
        Arc::new(TeamMemberBillingHooks::new(Arc::clone(&cell))),
    )?;
    reg.register(
        MONITOR_TABLE,
        Arc::new(MonitorBillingHooks::new(Arc::clone(&cell))),
    )?;
    let cfg = PgServiceConfig {
        hooks: reg,
        ..PgServiceConfig::default()
    };
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ));
    let pm_t = find_table(BILLING_PAYMENT_METHOD_TABLE).ok_or("pm")?;
    let inv_t = find_table(BILLING_INVOICE_TABLE).ok_or("inv")?;

    let mut root_p = InteractionProps::root();
    root_p.tenant_id = Some(p_tel.to_string());
    // pool = None -> NotEnabled BadData!
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false)
        .await
        .is_err());

    // Single-flight concurrent calls with delayed failing provider covering all BillingError -> DbError variants:
    for err in [
        BillingError::NotEnabled,
        BillingError::BadData("b".into()),
        BillingError::PaymentRequired("p".into()),
        BillingError::ServiceUnavailable("s".into()),
        BillingError::Api("a".into()),
    ] {
        cell.set(BillingHookRuntime {
            is_billing_enabled: true,
            pool: Some(pool.clone()),
            provider: Some(Arc::new(CustomErrorProvider { err, delay_ms: 40 })),
            cache: Some(Arc::clone(&local_cache)),
            semaphore: Arc::clone(&semaphore),
            plans: test_plans(),
            ..BillingHookRuntime::default()
        });
        let (r1, r2) = tokio::join!(
            svc.find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false),
            svc.find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false),
        );
        assert!(r1.is_err() && r2.is_err());
    }
    // Missing project & missing customer_id on PaymentMethod & Invoice hooks:
    let mut root_missing = InteractionProps::root();
    root_missing.tenant_id = Some(Uuid::new_v4().to_string());
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_missing, false)
        .await
        .is_err());
    let mut root_noc = InteractionProps::root();
    root_noc.tenant_id = Some(p_noc.to_string());
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_noc, false)
        .await
        .is_err());
    let mut root_mp2 = InteractionProps::root();
    root_mp2.tenant_id = Some(p_mp2.to_string());
    assert!(svc
        .find_by(inv_t, Map::new(), None, None, 0, 5, &root_mp2, false)
        .await
        .is_err());
    // count_by never syncs Stripe and succeeds even when paymentProviderCustomerId is NULL:
    assert_eq!(
        svc.count_by(pm_t, Map::new(), None, &root_noc, false)
            .await?
            .count,
        0
    );
    assert_eq!(
        svc.count_by(inv_t, Map::new(), None, &root_noc, false)
            .await?
            .count,
        0
    );
    // count_by with ignore_hooks = true skips hooks:
    let mut root_ign = root_p.clone();
    root_ign.ignore_hooks = true;
    let _ = svc
        .count_by(pm_t, Map::new(), None, &root_ign, false)
        .await?;
    let _ = svc
        .count_by(inv_t, Map::new(), None, &root_ign, false)
        .await?;
    // Closed pool on hooks:
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(closed_pool().await),
        provider: Some(Arc::clone(&stripe_raw) as Arc<dyn BillingProvider>),
        cache: None,
        semaphore: Arc::clone(&semaphore),
        plans: test_plans(),
        ..BillingHookRuntime::default()
    });
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false)
        .await
        .is_err());
    assert!(svc
        .find_by(inv_t, Map::new(), None, None, 0, 5, &root_p, false)
        .await
        .is_err());

    // Pin sync throttle (2nd call skips) + failing pin sync logged:
    let m_pin = MockStripe::default();
    m_pin.on(
        "GET /payment_methods",
        vec![
            list(
                json!([{ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(
                json!([{ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } }]),
                false,
            ),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    m_pin.on("GET /customers/cus_telerr", vec![
        reply(200, json!({ "id": "cus_telerr", "invoice_settings": { "default_payment_method": "pm_1" } })),
        refusal(500, "api_error", None, "pin boom"),
        reply(200, json!({ "id": "cus_telerr", "invoice_settings": { "default_payment_method": "pm_1" } })),
    ]);
    let b_pin = m_pin.serve().await?;
    let s_pin: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_pin", Some(b_pin))?.with_retry_scale_ms(1));
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(s_pin),
        cache: Some(Arc::clone(&local_cache)),
        semaphore: Arc::clone(&semaphore),
        plans: test_plans(),
        ..BillingHookRuntime::default()
    });
    // 1st call attempts pin sync (fails, logged!) and sets throttle timestamp; 2nd call skips throttle!
    let _ = svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false)
        .await?;
    let _ = svc
        .find_by(pm_t, Map::new(), None, None, 0, 5, &root_p, false)
        .await?;
    // count_by makes zero Stripe calls even with a live provider and NULL customer ID:
    let calls_before_count = m_pin.calls().len();
    assert_eq!(
        svc.count_by(pm_t, Map::new(), None, &root_noc, false)
            .await?
            .count,
        0
    );
    assert_eq!(
        svc.count_by(inv_t, Map::new(), None, &root_noc, false)
            .await?
            .count,
        0
    );
    assert_eq!(m_pin.calls().len(), calls_before_count);

    // Invoice lock cache double-check: hold lock briefly, write cache while held, release -> waiter sees cache!
    let lock_req = ou_cache::redis_semaphore::LockRequest {
        namespace: ou_ee::billing::INVOICE_LIST_LOCK_NAMESPACE.to_string(),
        key: p_tel.to_string(),
        lock_timeout: Some(std::time::Duration::from_secs(5)),
        acquire_timeout: Some(std::time::Duration::from_secs(2)),
        ..ou_cache::redis_semaphore::LockRequest::default()
    };
    let held = semaphore.lock(lock_req).await?;
    let svc_c = Arc::clone(&svc);
    let rp_c = root_p.clone();
    let waiter = tokio::spawn(async move {
        svc_c
            .find_by(inv_t, Map::new(), None, None, 0, 5, &rp_c, false)
            .await
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    PgBillingStore::remember_invoice_list_read(Some(local_cache.as_ref()), p_tel, now).await;
    semaphore.release(&held).await?;
    assert!(waiter.await??.rows.is_empty());

    // 8. Custom HTTP routes & webhook error/edge branches (provider=None, closed DB, billing_error_response,
    //    webhook with provider=None & invoice.finalized edge cases, PgNotificationRechargeService non-stripe error).
    let ids = Identities::new();
    let pt_str = ids.known_project(&p_tel.to_string());
    let owner = ids.member(pt_str, &["ProjectOwner"])?;
    let bad_pid_str = ids.known_project("not-a-uuid");
    let bad_owner = ids.member(bad_pid_str, &["ProjectOwner"])?;

    let no_prov_app = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(true, "sec", None, Arc::clone(&store))
                .with_cache(Some(Arc::clone(&local_cache))),
        ),
        ids.auth(),
    );
    assert_eq!(
        send(
            &no_prov_app,
            "POST",
            "/billing-payment-methods/setup",
            &[owner, tenant(pt_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &no_prov_app,
            "POST",
            "/billing-payment-methods/setup",
            &[bad_owner, tenant(bad_pid_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &no_prov_app,
            "POST",
            "/billing-payment-methods/set-default",
            &[owner, tenant(pt_str)],
            Some(br#"{"data":{"paymentProviderPaymentMethodId":"pm_1"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &no_prov_app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(pt_str)],
            Some(br#"{"data":{"paymentProviderInvoiceId":"in_1"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // Webhook with provider=None: subscription, payment_method, invoice.finalized (missing customer/id/provider), unknown event!
    let wh_send = |app: &Router, ev: Value| {
        let app = app.clone();
        async move {
            let body = serde_json::to_vec(&ev)?;
            let sig = sign_stripe_webhook_payload(&body, "sec", Utc::now().timestamp())?;
            let sig_r: &'static str = Box::leak(sig.into_boxed_str());
            send(
                &app,
                "POST",
                "/billing/webhook",
                &[("stripe-signature", sig_r)],
                Some(body),
            )
            .await
        }
    };
    assert_eq!(wh_send(&no_prov_app, json!({"id":"e","type":"customer.subscription.updated","data":{"object":{"id":"sub_te_p","status":"active"}}})).await?.0, StatusCode::OK);
    assert_eq!(wh_send(&no_prov_app, json!({"id":"e","type":"payment_method.attached","data":{"object":{"id":"pm_np","customer":"cus_telerr","type":"card","card":{"last4":"1234"}}}})).await?.0, StatusCode::OK);
    assert_eq!(
        wh_send(
            &no_prov_app,
            json!({"id":"e","type":"invoice.finalized","data":{"object":{}}})
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        wh_send(
            &no_prov_app,
            json!({"id":"e","type":"invoice.finalized","data":{"object":{"customer":"cus_telerr"}}})
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(wh_send(&no_prov_app, json!({"id":"e","type":"invoice.finalized","data":{"object":{"customer":"cus_telerr","id":"in_x"}}})).await?.0, StatusCode::OK);
    assert_eq!(
        wh_send(
            &no_prov_app,
            json!({"id":"e","type":"charge.refunded","data":{"object":{}}})
        )
        .await?
        .0,
        StatusCode::OK
    );

    // billing_error_response 400 + 500 + closed pool on setup + webhook + invoice.finalized should_send error/false/fallback:
    let err_app = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(
                true,
                "sec",
                Some(Arc::new(CustomErrorProvider {
                    err: BillingError::BadData("bd".into()),
                    delay_ms: 0,
                })),
                Arc::clone(&store),
            )
            .with_mailer(Some(Arc::new(RecordingMailer::default()))),
        ),
        ids.auth(),
    );
    assert_eq!(
        send(
            &err_app,
            "POST",
            "/billing-payment-methods/setup",
            &[owner, tenant(pt_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &err_app,
            "POST",
            "/billing-payment-methods/set-default",
            &[owner, tenant(pt_str)],
            Some(br#"{"data":{"paymentProviderPaymentMethodId":"pm_1"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &err_app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(pt_str)],
            Some(br#"{"data":{"paymentProviderInvoiceId":"in_1"}}"#.to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(wh_send(&err_app, json!({"id":"e","type":"payment_method.attached","data":{"object":{"id":"pm_e","customer":"cus_telerr"}}})).await?.0, StatusCode::OK);
    // Whether that customer's invoices are emailed is not known, so Stripe is to send it again.
    assert_eq!(wh_send(&err_app, json!({"id":"e","type":"invoice.finalized","data":{"object":{"id":"in_e","customer":"cus_telerr"}}})).await?.0, StatusCode::INTERNAL_SERVER_ERROR);

    let err500_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(
            true,
            "sec",
            Some(Arc::new(CustomErrorProvider {
                err: BillingError::StripeApi {
                    status: 500,
                    message: "boom".into(),
                },
                delay_ms: 0,
            })),
            Arc::clone(&store),
        )),
        ids.auth(),
    );
    assert_eq!(
        send(
            &err500_app,
            "POST",
            "/billing-payment-methods/setup",
            &[owner, tenant(pt_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    let closed_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(
            true,
            "sec",
            None,
            Arc::clone(&closed_store),
        )),
        ids.auth(),
    );
    assert_eq!(
        send(
            &closed_app,
            "POST",
            "/billing-payment-methods/setup",
            &[owner, tenant(pt_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(wh_send(&closed_app, json!({"id":"e","type":"customer.subscription.updated","data":{"object":{"id":"s","status":"active"}}})).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(wh_send(&closed_app, json!({"id":"e","type":"payment_method.attached","data":{"object":{"id":"pm","customer":"c"}}})).await?.0, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(wh_send(&closed_app, json!({"id":"e","type":"invoice.payment_succeeded","data":{"object":{"id":"in","customer":"c"}}})).await?.0, StatusCode::INTERNAL_SERVER_ERROR);

    // PgNotificationRechargeService closed DB & non-Stripe error:
    let closed_rech = PgNotificationRechargeService::new(
        Arc::clone(&closed_store),
        Arc::clone(&semaphore),
        None,
        "",
    );
    assert!(closed_rech
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_tel,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            true,
            Some(&err_prov),
        )
        .await
        .is_err());
    let rech =
        PgNotificationRechargeService::new(Arc::clone(&store), Arc::clone(&semaphore), None, "");
    assert!(rech
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_tel,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: false
            },
            true,
            Some(&err_prov),
        )
        .await
        .is_err());

    // TeamMember/Monitor hooks when billing disabled + non-active Monitor update + enqueue error when ou_jobs absent!
    cell.set(BillingHookRuntime {
        is_billing_enabled: false,
        pool: Some(pool.clone()),
        ..BillingHookRuntime::default()
    });
    let mon_t = find_table(MONITOR_TABLE).ok_or("mon")?;
    let tm_t = find_table(TEAM_MEMBER_TABLE).ok_or("tm")?;
    let mut del_empty = DeleteBy::new(Map::new(), root_p.clone());
    del_empty.limit = 1;
    let _ = svc.delete_by(tm_t, del_empty.clone()).await?;
    let _ = svc.delete_by(mon_t, del_empty).await?;
    let mut upd_name = Map::new();
    upd_name.insert("name".into(), Value::String("Renamed".into()));
    let _ = svc
        .update_by(mon_t, UpdateBy::new(Map::new(), upd_name, root_p.clone()))
        .await?;
    // Enqueue warning path (ou_jobs table dropped). A plan this server does not know would pay for
    // no monitor.
    sqlx::query("DROP TABLE ou_jobs").execute(&pool).await?;
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        plans: test_plans(),
        ..BillingHookRuntime::default()
    });
    let ms = insert_monitor_status(&pool, p_tel).await?;
    let mut mdata = Map::new();
    mdata.insert("projectId".into(), Value::String(p_tel.to_string()));
    mdata.insert("name".into(), Value::String("DropQMon".into()));
    mdata.insert("monitorType".into(), Value::String("API".into()));
    mdata.insert(
        "currentMonitorStatusId".into(),
        Value::String(ms.to_string()),
    );
    let created_mon = svc.create(mon_t, mdata, &root_p, Vec::new()).await?;
    let mon_id_val = created_mon.record.get("_id").cloned().ok_or("mon _id")?;

    // 7. Remaining 100%-line-coverage branches across workers.rs, billing_hooks.rs, and pg_billing.rs:
    // 7a. A job of OneUptime Cloud's whose database cannot be read has failed:
    let closed_pg = closed_pool().await;
    let ch2 = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let closed_lic = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::new(closed_pg.clone())),
        TrustedLicenseKeyRing::default(),
    ));
    let closed_sl = Arc::new(SessionLengthProvider::new(Arc::new(
        PgSessionLengthStore::new(closed_pg.clone()),
    )));
    let closed_aud = Arc::new(PgAuditLogRecorder::new(
        closed_pg.clone(),
        ch2.clone(),
        Arc::clone(&closed_lic),
        false,
    ));
    let closed_gov = Arc::new(PgGovernanceStore::new(closed_pg.clone(), ch2, None));
    let closed_job_ctx = Arc::new(EnterpriseJobContext::new(
        closed_pg.clone(),
        None,
        EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
        closed_lic,
        closed_sl,
        closed_aud,
        closed_gov,
        None,
    ));
    let closed_exec = EnterpriseJobExecutor::new(closed_job_ctx);
    let overdue_spec = enterprise_job_catalog()
        .iter()
        .find(|s| s.name == "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue")
        .ok_or("the job of the overdue subscriptions")?;
    assert!(closed_exec
        .execute(
            overdue_spec,
            &WorkerJobContext::new(
                overdue_spec.name,
                overdue_spec.queue,
                json!({}),
                JobDeadline::none()
            ),
        )
        .await
        .is_err());

    // 7b. billing_hooks.rs: require_enabled_provider(is_billing_enabled=true, provider=None),
    //     10m pin throttle false branch, best-effort pin sync Err, leader cancel -> interrupted,
    //     find_affected_project_ids with tenant props + closed-pool service error.
    let pm_t = find_table(BILLING_PAYMENT_METHOD_TABLE).ok_or("pm_t")?;
    let mut pt_props = InteractionProps::root();
    pt_props.tenant_id = Some(p_tel.to_string());
    // is_billing_enabled=true, provider=None -> BILLING_NOT_ENABLED:
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: None,
        ..BillingHookRuntime::default()
    });
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 10, &pt_props, false)
        .await
        .is_err());
    // Invalid tenant UUID -> ProjectID not found:
    let mut bad_tid_props = InteractionProps::root();
    bad_tid_props.tenant_id = Some("not-a-uuid".into());
    assert!(svc
        .find_by(pm_t, Map::new(), None, None, 0, 10, &bad_tid_props, false)
        .await
        .is_err());
    // ScriptedProvider with default method + failing pin sync: reset throttle so 1st call hits error log, 2nd call hits 10m throttle false!
    pm_hooks.reset_subscription_sync_throttle();
    let pin_fail_prov = Arc::new(ScriptedProvider::new());
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(pin_fail_prov.clone()),
        ..BillingHookRuntime::default()
    });
    let _ = svc
        .find_by(pm_t, Map::new(), None, None, 0, 10, &pt_props, false)
        .await?;
    let _ = svc
        .find_by(pm_t, Map::new(), None, None, 0, 10, &pt_props, false)
        .await?;
    // Leader cancellation mid-flight -> follower gets "Payment method sync interrupted":
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::new(CustomErrorProvider {
            err: BillingError::BadData("slow".into()),
            delay_ms: 600,
        })),
        ..BillingHookRuntime::default()
    });
    let svc_l = Arc::clone(&svc);
    let pt_l = pt_props.clone();
    let leader = tokio::spawn(async move {
        let _ = svc_l
            .find_by(pm_t, Map::new(), None, None, 0, 10, &pt_l, false)
            .await;
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    let svc_f = Arc::clone(&svc);
    let pt_f = pt_props.clone();
    let follower = tokio::spawn(async move {
        svc_f
            .find_by(pm_t, Map::new(), None, None, 0, 10, &pt_f, false)
            .await
    });
    tokio::time::sleep(Duration::from_millis(40)).await;
    leader.abort();
    assert!(follower.await?.is_err());
    // find_affected_project_ids with tenant props on real Monitor row + closed-pool service error:
    cell.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        ..BillingHookRuntime::default()
    });
    let mut del_q = Map::new();
    del_q.insert("_id".into(), mon_id_val);
    let mut del_mon = DeleteBy::new(del_q, pt_props.clone());
    del_mon.limit = 1;
    let _ = svc.delete_by(mon_t, del_mon).await?;
    // Also delete_by with tenant_id = None (hits false branch of props.normalized_tenant_id()):
    let mut del_root_none = DeleteBy::new(Map::new(), InteractionProps::root());
    del_root_none.limit = 1;
    let _ = svc.delete_by(mon_t, del_root_none).await?;
    let mut closed_reg = PgHookRegistry::new();
    register_billing_model_hooks(&mut closed_reg, Arc::clone(&cell))?;
    let closed_cfg = PgServiceConfig {
        hooks: closed_reg,
        ..PgServiceConfig::default()
    };
    let closed_hooks_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(closed_pg.clone(), None)),
        closed_cfg,
    );
    let mut del_closed = DeleteBy::new(Map::new(), pt_props.clone());
    del_closed.limit = 1;
    let _ = closed_hooks_svc.delete_by(mon_t, del_closed).await;

    // 7c. NotificationBillingMailer with Some(project_id) & send_invoice_email with empty dashboard_url:
    let real_mailer =
        NotificationBillingMailer::from_env(pool.clone(), &EnvSource::new(), None, "");
    let _ = real_mailer
        .send_template("a@b.test", "Sub", "Invoice.hbs", Map::new(), Some(p_tel))
        .await;
    let rec_m = RecordingMailer::default();
    let det_empty_dash = StripeInvoiceEmailDetails {
        id: "in_ed".into(),
        number: None,
        created: None,
        amount_due: 500,
        currency: "usd".into(),
        invoice_pdf: None,
        description: None,
        customer_email: Some("ed@test.local".into()),
        customer_id: None,
    };
    assert_eq!(
        send_invoice_email(&rec_m, &det_empty_dash, &[], Some(p_tel), "", now).await,
        Ok(())
    );
    assert_eq!(rec_m.take().len(), 1);

    // 7d. PgPayAsYouGoService: corrupt/wrong-gen/bad-verdict cache entries, mid-flight invalidation,
    //     reseller without PromoCode, stale paymentProviderPaymentMethodReadAt!
    let p_edge_payg = insert_project(
        &pool,
        "EdgePayg",
        Some("cus_edge_payg"),
        Some("price_free_m"),
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    // Assign resellerId + resellerPlanId WITHOUT PromoCode -> falls through Reseller check!
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = $2, "resellerPlanId" = $3 WHERE _id = $1"#)
        .bind(p_edge_payg)
        .bind(reseller_id)
        .bind(reseller_plan_id)
        .execute(&pool)
        .await?;
    // Cache=None with use_cache=true (hits self.cache = None):
    let _ = payg_no_cache
        .evaluate_verdict(p_tel, true, None, true, now)
        .await?;
    // Project with plan_id = None and kept_read_at = None (hits plan_id=None & read_at=None):
    let p_noplan = insert_project(
        &pool,
        "NoPlanPayg",
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(
        payg_local
            .evaluate_verdict(p_noplan, true, None, true, now)
            .await?,
        PaygVerdict::None
    );
    // Stale kept payment method (> 24h old):
    payg_local
        .keep_payment_method(p_edge_payg, true, now - ChronoDuration::hours(48))
        .await?;
    // Put invalid cache entries and verify parse_cached_verdict rejects each:
    let vkey = format!("billing-admission-{p_edge_payg}");
    for bad in ["no-pipe", "paid-plan|999999", "bogus-verdict|0"] {
        let _ = local_cache
            .set(&vkey, bad.to_string(), Duration::from_secs(60))
            .await;
        let _ = payg_local
            .evaluate_verdict(p_edge_payg, true, None, true, now)
            .await?;
    }
    // Mid-flight invalidation (gen_after != gen_before):
    payg_local.invalidate(p_edge_payg).await;
    let mut inv_prov = ScriptedProvider::new();
    inv_prov.invalidate_payg = Some((payg_local.clone(), p_edge_payg));
    assert_eq!(
        payg_local
            .evaluate_verdict(p_edge_payg, true, Some(&inv_prov), true, now)
            .await?,
        PaygVerdict::PaymentMethod
    );

    // 7e. find_project_subscriptions_by_customer_id (plan-only + metered-only) &
    //     sync_matched_subscriptions (status_cache hit, unpaid_cache hit, no-customer inactive, CAS miss):
    let p_plan_only = insert_project(
        &pool,
        "PlanOnly",
        Some("cus_split"),
        None,
        Some("sub_shared"),
        None,
        Some("unpaid"),
        None,
        None,
    )
    .await?;
    let p_met_only = insert_project(
        &pool,
        "MetOnly",
        Some("cus_split"),
        None,
        None,
        Some("sub_shared"),
        None,
        Some("unpaid"),
        None,
    )
    .await?;
    let _ = (p_plan_only, p_met_only);
    let mut split_prov = ScriptedProvider::new();
    split_prov.sub_status = SubscriptionStatus::Unpaid;
    split_prov.has_unpaid_invoice = true;
    // Triggers invoice.paid for cus_split -> loads plan-only + metered-only, hits status_cache AND unpaid_cache!
    let _ = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "ev_split".into(),
                event_type: "invoice.paid".into(),
                data: json!({ "object": { "id": "in_sp", "customer": "cus_split" } }),
            },
            &split_prov,
            now,
        )
        .await?;
    // refresh_subscription_status when inactive AND has_unpaid == true (does NOT reactivate!):
    store
        .refresh_subscription_status(p_plan_only, &split_prov, &semaphore, now)
        .await?;
    // sub_nocust has customer_id = None -> hits `else { false }` in sync_matched_subscriptions:
    let _ = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "ev_nocust".into(),
                event_type: "customer.subscription.updated".into(),
                data: json!({ "object": { "id": "sub_nocust", "status": "unpaid" } }),
            },
            &split_prov,
            now,
        )
        .await?;
    // CAS miss: provider mutates Project.paymentProviderSubscriptionStatus before CAS executes!
    let p_cas = insert_project(
        &pool,
        "CasMiss",
        Some("cus_cas"),
        None,
        Some("sub_cas"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    let mut cas_prov = ScriptedProvider::new();
    cas_prov.sub_status = SubscriptionStatus::Unpaid;
    cas_prov.has_unpaid_invoice = true;
    cas_prov.mutate_project_status = Some((pool.clone(), p_cas, "canceled".into()));
    let r_cas = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "ev_cas".into(),
                event_type: "customer.subscription.updated".into(),
                data: json!({ "object": { "id": "sub_cas", "status": "unpaid" } }),
            },
            &cas_prov,
            now,
        )
        .await?;
    assert_eq!(r_cas.statuses_written, 0);
    // CheckSubscriptionStatus CAS miss + completed pass same-day skip + restart when start_pass_when_done=true!
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'active' WHERE _id = $1"#,
    )
    .bind(p_cas)
    .execute(&pool)
    .await?;
    cas_prov
        .list_subs_queue
        .lock()
        .push_back(ou_billing::SubscriptionStatusPage {
            subscriptions: vec![ou_billing::SubscriptionStatusEntry {
                id: "sub_cas".into(),
                status: SubscriptionStatus::Unpaid,
            }],
            has_more: false,
        });
    let _ = store
        .check_subscription_statuses_with_pass(
            Some(&cas_prov),
            Some(local_cache.as_ref()),
            now,
            false,
            SUBSCRIPTION_STATUS_RUN_BUDGET,
            &JobDeadline::none(),
        )
        .await?;
    // Same day, start_pass_when_done=false -> immediate return:
    assert_eq!(
        store
            .check_subscription_statuses_with_pass(
                Some(&cas_prov),
                Some(local_cache.as_ref()),
                now,
                false,
                SUBSCRIPTION_STATUS_RUN_BUDGET,
                &JobDeadline::none()
            )
            .await?
            .statuses_written,
        0
    );
    // Same day, start_pass_when_done=true -> restarts fresh pass:
    let _ = store
        .check_subscription_statuses_with_pass(
            Some(&cas_prov),
            Some(local_cache.as_ref()),
            now,
            true,
            SUBSCRIPTION_STATUS_RUN_BUDGET,
            &JobDeadline::none(),
        )
        .await?;

    // 7f. reconcile_drifted_seats empty (0 drifted), send_overdue_subscription_emails(None),
    //     report_active_monitor_usage_with_provider (no metered sub + unauthorized PAYG), and the
    //     daily report (a pass carried on, one that is done, a new one, without a cache, no PAYG
    //     auth, an unknown product, a row another report claims first, another run's lock):
    let _ = store
        .reconcile_drifted_seats(Some(&split_prov), &SubscriptionPlans::default(), &semaphore)
        .await?;
    assert_eq!(
        store
            .reconcile_drifted_seats(Some(&split_prov), &SubscriptionPlans::default(), &semaphore)
            .await?,
        0
    );
    let _ = store.send_overdue_subscription_emails(None, "").await?;

    // Project with metered_sub_id but NO payment method (unauthorized PAYG) + unreported telemetry + unknown productType:
    let p_noauth = insert_project(
        &pool,
        "NoAuthTel",
        None,
        Some("price_free_m"),
        None,
        Some("sub_noauth_m"),
        Some("active"),
        Some("active"),
        None,
    )
    .await?;
    let p_race = insert_project(
        &pool,
        "RaceTel",
        Some("cus_race"),
        Some("price_free_m"),
        None,
        Some("sub_race_m"),
        Some("active"),
        Some("active"),
        None,
    )
    .await?;
    let race_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $2, '01-01-2026', 'Logs', 20, 2.00, false, $3),
                  ($4, 1, $5, '01-01-2026', 'Logs', 20, 2.00, false, $6),
                  ($7, 1, $5, '01-01-2026', 'UnknownProduct', 20, 2.00, false, $8)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p_noauth)
    .bind(Uuid::new_v4())
    .bind(race_row_id)
    .bind(p_race)
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let mut race_prov = ScriptedProvider::new();
    race_prov.mark_telemetry_reported = Some((pool.clone(), race_row_id));
    let race_prov_arc: Arc<dyn BillingProvider> = Arc::new(race_prov);
    let race_svc = BillingService::new(
        BillingSettings::new(true, "sk_test_x", ""),
        Some(Arc::clone(&race_prov_arc)),
    );
    // Active monitors on project without metered_sub_id + project without PAYG auth:
    let _ = store
        .report_active_monitor_usage_with_provider(p_edge_payg, &race_svc, &payg_local, now)
        .await?;
    let _ = store
        .report_active_monitor_usage_with_provider(p_noauth, &race_svc, &payg_local, now)
        .await?;
    // Seed in-progress pass in cache -> hits `Some(prev) => prev`:
    let in_prog = json!({
        "startedAt": now,
        "afterProjectId": null,
        "completedAt": null,
        "projectsReported": 0
    })
    .to_string();
    let _ = local_cache
        .set(METERED_REPORT_PASS_KEY, in_prog, Duration::from_secs(3600))
        .await;
    let _ = store
        .report_telemetry_metered_plan_with_provider(
            &race_svc,
            &payg_local,
            Some(local_cache.as_ref()),
            &semaphore,
            now,
            false,
        )
        .await?;
    // Completed pass same-day skip (start_pass_when_done=false -> 0):
    assert_eq!(
        store
            .report_telemetry_metered_plan_with_provider(
                &race_svc,
                &payg_local,
                Some(local_cache.as_ref()),
                &semaphore,
                now,
                false
            )
            .await?,
        0
    );
    // Completed pass restart (start_pass_when_done=true -> fresh pass) + cache=None:
    let _ = store
        .report_telemetry_metered_plan_with_provider(
            &race_svc,
            &payg_local,
            Some(local_cache.as_ref()),
            &semaphore,
            now,
            true,
        )
        .await?;
    // While another run holds the report's lock, this one reports nothing:
    let held_m = semaphore
        .lock(LockRequest {
            namespace: "Workers.Cron".into(),
            key: "MeteredPlan:ReportTelemetryMeteredPlan".into(),
            lock_timeout: Some(Duration::from_secs(10)),
            acquire_timeout: Some(Duration::from_secs(1)),
            ..LockRequest::default()
        })
        .await?;
    let reported = store
        .report_telemetry_metered_plan_with_provider(
            &race_svc,
            &payg_local,
            None,
            &semaphore,
            now,
            true,
        )
        .await?;
    assert_eq!(reported, 0);
    let _ = semaphore.release(&held_m).await;

    // 7g. PgNotificationRechargeService: lock acquisition timeout + non-StripeApi charge err + owner confirmation email:
    let rech_fast = PgNotificationRechargeService::new(
        Arc::clone(&store),
        Arc::clone(&semaphore),
        Some(Arc::new(RecordingMailer::default())),
        "https://dash.test",
    )
    .with_lock_acquire_timeout(Duration::from_millis(50));
    let held_r = semaphore
        .lock(LockRequest {
            namespace: "NotificationService.recharge".into(),
            key: p_tel.to_string(),
            lock_timeout: Some(Duration::from_secs(10)),
            acquire_timeout: Some(Duration::from_secs(1)),
            ..LockRequest::default()
        })
        .await?;
    assert!(rech_fast
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_tel,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true
            },
            true,
            Some(pin_fail_prov.as_ref()),
        )
        .await
        .is_err());
    let _ = semaphore.release(&held_r).await;
    // Non-StripeApi error from generate_invoice_and_charge_customer_with_email:
    assert!(rech_fast
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_tel,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true
            },
            true,
            Some(pin_fail_prov.as_ref()),
        )
        .await
        .is_err());
    // Success with send_owner_confirmation_email=true & mailer=Some (with owner) AND mailer=None:
    let mut ok_charge_prov = ScriptedProvider::new();
    ok_charge_prov.charge_err = None;
    let _ = rech_fast
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_met,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true,
            },
            true,
            Some(&ok_charge_prov),
        )
        .await?;
    let rech_nomail =
        PgNotificationRechargeService::new(Arc::clone(&store), Arc::clone(&semaphore), None, "");
    let _ = rech_nomail
        .recharge_balance(
            NotificationRechargeRequest {
                project_id: p_met,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: true,
            },
            true,
            Some(&ok_charge_prov),
        )
        .await?;

    // 7h. Routes: master admin without tenantid -> Project not found (L4067);
    //     pg_invoice_pay open->processing, open->requires_action(no secret), open->succeeded,
    //     Err->re-read paid, Err->re-read open(pi fallback) + ServiceUnavailable, pin sync fail;
    //     webhook payment_method unknown customer (no provider), invoice.finalized should_send=false & unknown project;
    //     DROP BillingInvoice -> invoice.paid apply_webhook_event DB error (L4464-4465)!
    let master = ids.master_admin()?;
    assert_eq!(
        send(
            &no_prov_app,
            "POST",
            "/billing-payment-methods/setup",
            &[master],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        wh_send(&no_prov_app, json!({"id":"e","type":"payment_method.attached","data":{"object":{"id":"pm_u","customer":"cus_unknown_pm"}}})).await?.0,
        StatusCode::OK
    );
    assert_eq!(
        wh_send(
            &no_prov_app,
            json!({"id":"e","type":"payment_method.attached","data":{"object":{"id":"pm_nocust"}}})
        )
        .await?
        .0,
        StatusCode::OK
    );

    let pay_prov = Arc::new(ScriptedProvider::new());
    let pay_app = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(true, "sec", Some(pay_prov.clone()), Arc::clone(&store))
                .with_mailer(Some(Arc::new(RecordingMailer::default()))),
        ),
        ids.auth(),
    );
    let pay_body = br#"{"data":{"paymentProviderInvoiceId":"in_script"}}"#.to_vec();
    // Case A: Ok(open) -> PI processing -> 200 paymentProcessing (also hits pin sync fail in finish_settled_invoice_payment!)
    pay_prov
        .pi_queue
        .lock()
        .push_back(Ok(ou_billing::PaymentIntentState {
            id: "pi_s".into(),
            status: "processing".into(),
            client_secret: None,
            payment_method_id: None,
            last_payment_error_message: None,
        }));
    let (st, v) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["paymentProcessing"], true);
    // Case B: Ok(open) -> PI requires_action without client_secret (require_client_secret_error=false) -> falls through to status="open"
    pay_prov
        .pi_queue
        .lock()
        .push_back(Ok(ou_billing::PaymentIntentState {
            id: "pi_s".into(),
            status: "requires_action".into(),
            client_secret: None,
            payment_method_id: None,
            last_payment_error_message: None,
        }));
    let (st, v) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "open");
    // Case C: Ok(open) -> PI succeeded -> 200 status="paid"
    pay_prov
        .pi_queue
        .lock()
        .push_back(Ok(ou_billing::PaymentIntentState {
            id: "pi_s".into(),
            status: "succeeded".into(),
            client_secret: None,
            payment_method_id: None,
            last_payment_error_message: None,
        }));
    let (st, v) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "paid");
    // Case D: Err(ServiceUnavailable) -> re-read invoice status="paid" -> 200 status="paid"
    pay_prov
        .pay_queue
        .lock()
        .push_back(Err(BillingError::ServiceUnavailable("tmp".into())));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "open".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "paid".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    let (st, v) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "paid");
    // Case E: Err(ServiceUnavailable) -> re-read invoice status="open", PI requires_payment_method (returns None), non-pending -> billing_error_response (503)
    pay_prov
        .pay_queue
        .lock()
        .push_back(Err(BillingError::ServiceUnavailable("tmp".into())));
    pay_prov
        .pi_queue
        .lock()
        .push_back(Ok(ou_billing::PaymentIntentState {
            id: "pi_s".into(),
            status: "requires_payment_method".into(),
            client_secret: None,
            payment_method_id: None,
            last_payment_error_message: None,
        }));
    let (st, _) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    // Case F: Ok(open) where re-read invoice has payment_intent_id = None -> falls through to status="open":
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "open".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "open".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    let (st, v) = send(
        &pay_app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(pt_str)],
        Some(pay_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["status"], "open");
    // Case G: Err(ServiceUnavailable) where re-read invoice is "void" (neither paid nor open):
    pay_prov
        .pay_queue
        .lock()
        .push_back(Err(BillingError::ServiceUnavailable("tmp".into())));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "open".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "void".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    assert_eq!(
        send(
            &pay_app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(pt_str)],
            Some(pay_body.clone())
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // Case H: Err(ServiceUnavailable) where re-read get_invoice returns Err:
    pay_prov
        .pay_queue
        .lock()
        .push_back(Err(BillingError::ServiceUnavailable("tmp".into())));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Ok(ou_billing::Invoice {
            id: "in_script".into(),
            amount: 1000,
            currency_code: "usd".into(),
            subscription_id: None,
            status: "open".into(),
            downloadable_link: "https://inv".into(),
            customer_id: "cus_telerr".into(),
            invoice_date: now,
            invoice_number: None,
            payment_intent_id: None,
        }));
    pay_prov
        .invoices_queue
        .lock()
        .push_back(Err(BillingError::ServiceUnavailable("reread fail".into())));
    assert_eq!(
        send(
            &pay_app,
            "POST",
            "/billing-invoices/pay",
            &[owner, tenant(pt_str)],
            Some(pay_body)
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // invoice.finalized should_send=false (returns early):
    assert_eq!(
        wh_send(&pay_app, json!({"id":"e","type":"invoice.finalized","data":{"object":{"id":"in_ns","customer":"cus_telerr"}}})).await?.0,
        StatusCode::OK
    );
    // invoice.finalized should_send=true + customer with NO project row -> fallback to customer_email:
    let mut send_true_prov = ScriptedProvider::new();
    send_true_prov.should_send_email = true;
    let send_true_app = build_pg_billing_router(
        Arc::new(
            PgBillingApiState::new(
                true,
                "sec",
                Some(Arc::new(send_true_prov)),
                Arc::clone(&store),
            )
            .with_mailer(Some(Arc::new(RecordingMailer::default()))),
        ),
        ids.auth(),
    );
    assert_eq!(
        wh_send(&send_true_app, json!({"id":"e","type":"invoice.finalized","data":{"object":{"id":"in_noproj","customer":"cus_no_proj_row","customer_email":"fallback@test.local","amount_due":500,"currency":"usd"}}})).await?.0,
        StatusCode::OK
    );

    // Drop BillingInvoice so invoice.paid succeeds on Project sync then fails on apply_webhook_event -> 500!
    sqlx::query(r#"DROP TABLE "BillingInvoice" CASCADE"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        wh_send(&pay_app, json!({"id":"e","type":"invoice.paid","data":{"object":{"id":"in_drop","customer":"cus_telerr","amount_paid":1000,"currency":"usd","status":"paid"}}})).await?.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    Ok(())
}

/// Regression test for customers with a Stripe customer credit balance (e.g. from a credit note):
/// when Stripe finalizes a prepaid top-up invoice directly to `status: "paid"` with `$0` due by
/// applying the customer's credit balance, enabling Auto Recharge in Project Settings and running
/// manual SMS/Call & AI recharges must succeed, credit the project's balance, email the invoice
/// when configured, and never call `/invoices/{id}/pay` or `/invoices/{id}/void`.
#[tokio::test]
async fn credit_balance_settled_prepaid_recharges_and_auto_recharge_save_succeed_without_paying_paid_invoice(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (cache, semaphore) = connect_cache().await;

    let project_id = insert_project(
        &pool,
        "Webplus Credit Project",
        Some("cus_credit_bal"),
        Some("price_growth_m"),
        Some("sub_credit_bal"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "smsOrCallCurrentBalanceInUSDCents" = 500,
               "aiCurrentBalanceInUSDCents" = 200,
               "enableAutoRechargeSmsOrCallBalance" = FALSE,
               "enableAutoRechargeAiBalance" = FALSE,
               "sendInvoicesByEmail" = TRUE,
               "financeAccountingEmail" = 'finance@webplus.test'
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let owner_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'owner@webplus.test', 'owner-webplus')"#)
        .bind(owner_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1, 1, $2, 'Owners', 'owners-webplus')"#)
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation") VALUES ($1, 1, $2, $3, $4, true)"#)
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(owner_id)
        .execute(&pool)
        .await?;
    sqlx::query(r#"INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission, "isBlockPermission") VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#)
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;

    let mock = MockStripe::default();
    let invoice_ids = [
        ("in_auto_sms", 2000_i64, -42991_i64, -40991_i64),
        ("in_auto_ai", 3000_i64, -40991_i64, -37991_i64),
        ("in_manual_sms", 2000_i64, -37991_i64, -35991_i64),
        ("in_manual_ai", 2500_i64, -35991_i64, -33491_i64),
    ];
    mock.on(
        "POST /invoices",
        invoice_ids
            .iter()
            .map(|(id, _, _, _)| reply(200, json!({ "id": id, "status": "draft" })))
            .collect(),
    );
    mock.on(
        "POST /invoiceitems",
        invoice_ids
            .iter()
            .enumerate()
            .map(|(idx, _)| reply(200, json!({ "id": format!("ii_credit_{idx}") })))
            .collect(),
    );
    for (id, total, starting, ending) in invoice_ids {
        mock.on(
            &format!("POST /invoices/{id}/finalize"),
            vec![reply(
                200,
                json!({
                    "id": id,
                    "status": "paid",
                    "paid": true,
                    "subtotal": total,
                    "total": total,
                    "starting_balance": starting,
                    "ending_balance": ending,
                    "amount_due": 0,
                    "amount_paid": 0,
                    "amount_remaining": 0,
                    "total_discount_amounts": []
                }),
            )],
        );
        // Tripwires: Stripe rejects /pay and /void on an already-paid invoice.
        mock.on(
            &format!("POST /invoices/{id}/pay"),
            vec![refusal(
                400,
                "invalid_request_error",
                None,
                "Invoice is already paid",
            )],
        );
        mock.on(
            &format!("POST /invoices/{id}/void"),
            vec![refusal(
                400,
                "invalid_request_error",
                None,
                "You can only pass in open invoices. This invoice isn't open.",
            )],
        );
    }
    mock.customer_holds("cus_credit_bal", &["pm_webplus"]);
    for id in ["in_auto_sms", "in_auto_ai"] {
        mock.on(
            &format!("GET /invoices/{id}"),
            vec![reply(
                200,
                json!({ "id": id, "amount_due": 0, "currency": "usd", "customer": "cus_credit_bal" }),
            )],
        );
    }
    mock.on(
        "GET /invoices/in_manual_sms",
        vec![reply(
            200,
            json!({
                "id": "in_manual_sms",
                "number": "DD6PXSOB-0023",
                "created": 1_700_000_000,
                "amount_due": 0,
                "currency": "usd",
                "invoice_pdf": "https://stripe.test/in_manual_sms.pdf",
                "customer_email": "owner@webplus.test",
                "customer": "cus_credit_bal"
            }),
        )],
    );
    mock.on(
        "GET /invoices/in_manual_ai",
        vec![reply(
            200,
            json!({
                "id": "in_manual_ai",
                "number": "DD6PXSOB-0024",
                "created": 1_700_000_000,
                "amount_due": 0,
                "currency": "usd",
                "invoice_pdf": "https://stripe.test/in_manual_ai.pdf",
                "customer_email": "owner@webplus.test",
                "customer": "cus_credit_bal"
            }),
        )],
    );

    let base = mock.serve().await?;
    let stripe =
        Arc::new(StripeBillingProvider::new("sk_test_credit", Some(base))?.with_retry_scale_ms(1));
    let mailer = Arc::new(RecordingMailer::default());
    let enterprise = Arc::new(EnterpriseBillingProvider::new(
        Arc::clone(&stripe),
        pool.clone(),
        Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>),
        "https://app.oneuptime.test",
    ));

    // 1. Turning Auto Recharge back on (Edit Auto Recharge -> Save Changes) triggers immediate
    //    low-balance recharges settled by customer credit balance and persists the settings.
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let charged_through = Arc::clone(&enterprise) as Arc<dyn BillingProvider>;
    let locks = Arc::new(LocalCacheBackend::new(64));
    let ai = AiBilling::new(
        Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service))),
        RechargeGuard::new(cache.clone(), Arc::clone(&locks) as _),
        true,
        Some(Arc::new(BillingProviderAiCreditCharger::new(Arc::clone(
            &charged_through,
        )))),
    );
    let sms_or_call =
        SmsOrCallAutoRecharge::new(pool.clone(), service, charged_through, cache.clone(), locks);
    let balance_recharges = BalanceRechargesRelay::default();
    let recharges = ServerBalanceRecharges::new(Arc::new(sms_or_call), ai);
    assert!(balance_recharges.fill(Some(Arc::new(recharges))));
    let mut registry = PgHookRegistry::new();
    registry.register(
        "Project",
        Arc::new(ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled: true,
            balance_recharges,
            ..ProjectBillingConfig::default()
        })),
    )?;
    let pg_svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let project_table = find_table("Project").ok_or("Project table metadata missing")?;
    let mut data = Map::new();
    data.insert(
        "enableAutoRechargeSmsOrCallBalance".to_string(),
        Value::Bool(true),
    );
    data.insert("autoRechargeSmsOrCallByBalanceInUSD".to_string(), json!(20));
    data.insert(
        "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD".to_string(),
        json!(10),
    );
    data.insert("enableAutoRechargeAiBalance".to_string(), Value::Bool(true));
    data.insert("autoAiRechargeByBalanceInUSD".to_string(), json!(30));
    data.insert(
        "autoRechargeAiWhenCurrentBalanceFallsInUSD".to_string(),
        json!(10),
    );
    let mut props = InteractionProps::for_user(owner_id.to_string(), Some(project_id.to_string()));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![project_id.to_string()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        project_id.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    let updated = pg_svc
        .update_one_by_id(project_table, project_id, data, None, &props)
        .await?;
    assert_eq!(updated, 1);

    let (sms_enabled, ai_enabled, sms_bal, ai_bal): (bool, bool, i32, i32) = sqlx::query_as(
        r#"SELECT "enableAutoRechargeSmsOrCallBalance",
                  "enableAutoRechargeAiBalance",
                  "smsOrCallCurrentBalanceInUSDCents",
                  "aiCurrentBalanceInUSDCents"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(sms_enabled);
    assert!(ai_enabled);
    assert_eq!(sms_bal, 2500);
    assert_eq!(ai_bal, 3200);
    let written: Vec<String> = mock
        .take_calls()
        .iter()
        .map(Call::route)
        .filter(|route| route.starts_with("POST "))
        .collect();
    assert_eq!(
        written,
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_auto_sms/finalize",
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_auto_ai/finalize",
        ]
    );
    let invoices_of_the_save: Vec<(String, String)> = mailer
        .take()
        .into_iter()
        .map(|email| (email.template, email.recipient))
        .collect();
    let to_finance = (
        "Invoice.hbs".to_string(),
        "finance@webplus.test".to_string(),
    );
    assert_eq!(invoices_of_the_save, vec![to_finance.clone(), to_finance]);

    // 2. Manual SMS/Call and AI recharges through PgNotificationRechargeService also succeed,
    //    credit PostgreSQL balances, deliver finance + owner emails, and never call /pay or /void.
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let recharge_svc = PgNotificationRechargeService::new(
        Arc::clone(&store),
        Arc::clone(&semaphore),
        Some(Arc::clone(&mailer) as Arc<dyn BillingMailer>),
        "https://app.oneuptime.test",
    );
    let after_manual_sms = recharge_svc
        .recharge_balance(
            NotificationRechargeRequest {
                project_id,
                amount_in_usd: 20.0,
                is_automatic: false,
                send_owner_confirmation_email: true,
            },
            true,
            Some(enterprise.as_ref()),
        )
        .await?;
    assert_eq!(after_manual_sms, 4500);

    let after_manual_ai = recharge_svc
        .recharge_ai_balance(
            NotificationRechargeRequest {
                project_id,
                amount_in_usd: 25.0,
                is_automatic: false,
                send_owner_confirmation_email: false,
            },
            enterprise.as_ref(),
        )
        .await?;
    assert_eq!(after_manual_ai, 5700);

    let routes = mock.routes();
    assert!(!routes.iter().any(|r| r.ends_with("/pay")));
    assert!(!routes.iter().any(|r| r.ends_with("/void")));
    assert!(routes
        .iter()
        .any(|r| r == "POST /invoices/in_manual_sms/finalize"));
    assert!(routes
        .iter()
        .any(|r| r == "POST /invoices/in_manual_ai/finalize"));

    let sent = mailer.take();
    assert_eq!(
        sent.iter()
            .filter(|m| m.template == "Invoice.hbs" && m.recipient == "finance@webplus.test")
            .count(),
        2
    );
    assert!(sent
        .iter()
        .any(|m| m.template == "SimpleMessage.hbs" && m.recipient == "owner@webplus.test"));

    Ok(())
}

/// `NotificationBillingMailer::from_env` and `from_service` must decrypt `GlobalConfig`
/// SMTP credentials with the server's real `ENCRYPTION_SECRET` and rotated
/// `ENCRYPTION_SECRET_PREVIOUS` (never transmitting raw ciphertext under a hardcoded
/// default key) and permit private-network SMTP when `BILLING_ENABLED=false` (Part of #16627).
#[tokio::test]
async fn notification_billing_mailer_decrypts_smtp_password_with_real_and_rotated_secret(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let captured_passwords: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let capture_clone = Arc::clone(&captured_passwords);
    let subjects: Arc<Mutex<Vec<String>>> = Arc::default();
    let sent_subjects = Arc::clone(&subjects);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let smtp_port = listener.local_addr()?.port();
    let smtp_srv = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let cap = Arc::clone(&capture_clone);
            let subjects = Arc::clone(&sent_subjects);
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut reader = BufReader::new(reader);
                let _ = writer.write_all(b"220 mock-smtp.local ESMTP\r\n").await;
                let mut line = String::new();
                let mut in_data = false;
                loop {
                    line.clear();
                    let Ok(n) = reader.read_line(&mut line).await else {
                        break;
                    };
                    if n == 0 {
                        break;
                    }
                    let trimmed = line.trim_end_matches(['\r', '\n']);
                    if in_data {
                        if let Some(subject) = trimmed.strip_prefix("Subject: ") {
                            subjects.lock().push(subject.to_string());
                        }
                        if trimmed == "." {
                            in_data = false;
                            let _ = writer.write_all(b"250 OK\r\n").await;
                        }
                        continue;
                    }
                    let upper = trimmed.to_ascii_uppercase();
                    if upper.starts_with("EHLO") || upper.starts_with("HELO") {
                        let _ = writer
                            .write_all(b"250-mock-smtp.local\r\n250 AUTH PLAIN\r\n")
                            .await;
                    } else if upper.starts_with("AUTH PLAIN ") {
                        let b64 = trimmed["AUTH PLAIN ".len()..].trim();
                        if let Ok(decoded) = BASE64_STD.decode(b64) {
                            let parts: Vec<&[u8]> = decoded.split(|&b| b == 0).collect();
                            if let Some(pw) = parts.last() {
                                cap.lock().push(String::from_utf8_lossy(pw).to_string());
                            }
                        }
                        let _ = writer.write_all(b"235 Auth OK\r\n").await;
                    } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") {
                        let _ = writer.write_all(b"250 OK\r\n").await;
                    } else if upper == "DATA" {
                        in_data = true;
                        let _ = writer.write_all(b"354 End with .\r\n").await;
                    } else if upper == "QUIT" {
                        let _ = writer.write_all(b"221 Bye\r\n").await;
                        break;
                    } else {
                        let _ = writer.write_all(b"250 OK\r\n").await;
                    }
                }
            });
        }
    });

    let real_secret = "non-default-prod-encryption-secret-16627";
    let plaintext_pw = "real-smtp-password-16627";
    let encrypted_pw = ou_crypto::encrypt(plaintext_pw, real_secret);
    sqlx::query(
        r#"INSERT INTO "GlobalConfig"
           (_id, version, "emailServerType", "isSMTPSecure", "smtpHost", "smtpPort",
            "smtpUsername", "smtpPassword", "smtpFromEmail", "smtpFromName")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, 'Custom SMTP', false,
                   '127.0.0.1', $1, 'billing-user', $2, 'billing@oneuptime.test', 'OneUptime')
           ON CONFLICT (_id) DO UPDATE SET
             "emailServerType" = EXCLUDED."emailServerType",
             "isSMTPSecure" = EXCLUDED."isSMTPSecure",
             "smtpHost" = EXCLUDED."smtpHost",
             "smtpPort" = EXCLUDED."smtpPort",
             "smtpUsername" = EXCLUDED."smtpUsername",
             "smtpPassword" = EXCLUDED."smtpPassword",
             "smtpFromEmail" = EXCLUDED."smtpFromEmail",
             "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(i32::from(smtp_port))
    .bind(&encrypted_pw)
    .execute(&pool)
    .await?;

    // 1. `from_env` with real non-default `ENCRYPTION_SECRET` decrypts password accurately.
    let env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", real_secret),
        ("BILLING_ENABLED", "false"),
    ]);
    let mailer = NotificationBillingMailer::from_env(pool.clone(), &env, None, "https://app.test");
    mailer
        .send_template(
            "owner@oneuptime.test",
            "Invoice of {{Acme}}",
            "SimpleMessage.hbs",
            Map::from_iter([("message".to_string(), json!("Paid"))]),
            None,
        )
        .await
        .map_err(|e| format!("from_env send failed: {e}"))?;

    // 2. `from_service` with rotated `ENCRYPTION_SECRET_PREVIOUS` and live `EnterpriseFeatures`
    //    also decrypts the password encrypted under the previous secret.
    let rotated_env = EnvSource::from_pairs([
        ("ENCRYPTION_SECRET", "rotated-new-encryption-secret-16627"),
        ("ENCRYPTION_SECRET_PREVIOUS", real_secret),
        ("BILLING_ENABLED", "false"),
    ]);
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: rotated_env.encryption_secret_or_default(),
            previous_encryption_secret: rotated_env.previous_encryption_secret(),
            ..PgServiceConfig::default()
        },
    ));
    let service_mailer = NotificationBillingMailer::from_service(
        pg_service,
        &rotated_env,
        None,
        "https://app.test",
        Some(Arc::new(CommunityEditionFeatures)),
    );
    service_mailer
        .send_template(
            "owner@oneuptime.test",
            "Invoice Ready 2",
            "SimpleMessage.hbs",
            Map::from_iter([("message".to_string(), json!("Paid 2"))]),
            None,
        )
        .await
        .map_err(|e| format!("from_service send failed: {e}"))?;

    let seen = captured_passwords.lock().clone();
    assert_eq!(
        seen,
        vec![plaintext_pw.to_string(), plaintext_pw.to_string()],
        "SMTP server must receive decrypted plaintext password (never raw ciphertext)"
    );
    // A project's name is no template (#17387).
    assert_eq!(*subjects.lock(), ["Invoice of {{Acme}}", "Invoice Ready 2"]);
    smtp_srv.abort();
    Ok(())
}

/// Reseller `"refund"` deletes the project through `PgService` so `Project` billing delete
/// hooks fire (canceling Stripe subscriptions and recording `"DeletedProject"`), handles
/// already-deleted projects idempotently, and surfaces hook errors instead of silently
/// succeeding (#16541).
#[tokio::test]
async fn reseller_plan_refund_deletes_project_through_pg_service_hooks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let reseller_obj_id = Uuid::new_v4();
    let reseller_plan_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password)
           VALUES ($1, 1, 'appsumo-16541', 'AppSumo', 'Reseller', 'u', 'p')"#,
    )
    .bind(reseller_obj_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ResellerPlan" (_id, version, "resellerId", "planId", name, "planType", description)
           VALUES ($1, 1, $2, 'plan-16541', 'Tier 1', 'Growth', 'Desc')"#,
    )
    .bind(reseller_plan_id)
    .bind(reseller_obj_id)
    .execute(&pool)
    .await?;

    let project_id = insert_project(
        &pool,
        "Refunded Reseller Project",
        Some("cus_reseller_16541"),
        Some("price_growth_m"),
        Some("sub_reseller_16541"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "resellerId" = $2, "resellerPlanId" = $3, "resellerLicenseId" = 'LIC-16541'
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .bind(reseller_obj_id)
    .bind(reseller_plan_id)
    .execute(&pool)
    .await?;

    let mock_stripe = MockStripe::default();
    mock_stripe.on(
        "DELETE /subscriptions/sub_reseller_16541",
        vec![reply(
            200,
            json!({ "id": "sub_reseller_16541", "status": "canceled" }),
        )],
    );
    mock_stripe.on(
        "DELETE /subscriptions/sub_fail_16541",
        vec![refusal(500, "api_error", None, "Stripe unavailable")],
    );
    let stripe_base = mock_stripe.serve().await?;
    let stripe_provider: Arc<dyn BillingProvider> = Arc::new(
        StripeBillingProvider::new("sk_test_reseller_16541", Some(stripe_base))?
            .with_retry_scale_ms(1),
    );

    let runtime = Arc::new(BillingHookRuntimeCell::default());
    runtime.set(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::clone(&stripe_provider)),
        ..BillingHookRuntime::default()
    });
    let mut hooks = PgHookRegistry::default();
    hooks.register(
        "Project",
        Arc::new(ProjectHooks::with_billing(
            true,
            Some(Arc::clone(&stripe_provider)),
            None,
        )),
    )?;
    register_billing_model_hooks(&mut hooks, Arc::clone(&runtime))?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));

    let signing_key = TokenSigningKey::from_encryption_secret(Some("reseller-test-secret-16541"));
    let bearer = JsonWebToken::sign_reseller_token(
        &signing_key,
        &ResellerClaims {
            reseller_id: "appsumo-16541".to_string(),
        },
        3600,
        None,
    )?;
    let ids = Identities::new();
    let state = Arc::new(
        PgBillingApiState::new(
            true,
            "whsec",
            Some(Arc::clone(&stripe_provider)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_pg_service(pg_service)
        .with_token_signing_key(signing_key.clone()),
    );
    let router = build_pg_billing_router(state, ids.auth());

    let refund_body = json!({
        "action": "refund",
        "plan_id": "plan-16541",
        "uuid": "LIC-16541",
    });
    let req = Request::builder()
        .method("POST")
        .uri("/reseller-plan/action/appsumo-16541")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(refund_body.to_string()))?;
    let resp = router.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let body_bytes = resp.into_body().collect().await?.to_bytes();
    let body_json: Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(body_json["message"], json!("product refunded"));

    // 1. Project is deleted via PgService, Stripe subscription was canceled, and DeletedProject row recorded.
    let remaining: Option<Option<chrono::DateTime<Utc>>> =
        sqlx::query_scalar(r#"SELECT "deletedAt" FROM "Project" WHERE _id = $1"#)
            .bind(project_id)
            .fetch_optional(&pool)
            .await?;
    assert!(
        remaining.is_none() || remaining.flatten().is_some(),
        "expected Project row to be deleted, got {remaining:?}"
    );
    assert!(
        mock_stripe
            .routes()
            .iter()
            .any(|r| r == "DELETE /subscriptions/sub_reseller_16541"),
        "expected Project delete hook to cancel Stripe subscription: {:?}",
        mock_stripe.routes()
    );
    let deleted_project_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "DeletedProject" WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(deleted_project_count, 1);

    // 2. Idempotent repeat refund on already-deleted project still returns 200.
    let req2 = Request::builder()
        .method("POST")
        .uri("/reseller-plan/action/appsumo-16541")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(refund_body.to_string()))?;
    let resp2 = router.oneshot(req2).await?;
    assert_eq!(resp2.status(), StatusCode::OK);

    // 3. When a Project delete hook fails, reseller refund surfaces the error instead of faking 200.
    let failing_project_id = insert_project(
        &pool,
        "Failing Refund Project",
        Some("cus_fail_16541"),
        Some("price_growth_m"),
        Some("sub_fail_16541"),
        None,
        Some("active"),
        None,
        None,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "Project"
           SET "resellerId" = $2, "resellerPlanId" = $3, "resellerLicenseId" = 'LIC-FAIL-16541'
           WHERE _id = $1"#,
    )
    .bind(failing_project_id)
    .bind(reseller_obj_id)
    .bind(reseller_plan_id)
    .execute(&pool)
    .await?;
    struct FailingProjectDeleteHook;

    #[async_trait]
    impl ModelHooks for FailingProjectDeleteHook {
        async fn on_before_delete(
            &self,
            _ctx: HookContext<'_>,
            _delete_by: DeleteBy,
        ) -> Result<OnDelete, DbError> {
            Err(DbError::BadData("Project delete hook refused".to_string()))
        }
    }

    let failing_state = Arc::new(
        PgBillingApiState::new(
            true,
            "whsec",
            Some(Arc::clone(&stripe_provider)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_pg_service(Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: {
                    let mut h = PgHookRegistry::default();
                    h.register("Project", Arc::new(FailingProjectDeleteHook))?;
                    h
                },
                ..PgServiceConfig::default()
            },
        )))
        .with_token_signing_key(signing_key),
    );
    let failing_router = build_pg_billing_router(failing_state, ids.auth());
    let req3 = Request::builder()
        .method("POST")
        .uri("/reseller-plan/action/appsumo-16541")
        .header(header::AUTHORIZATION, format!("Bearer {bearer}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "action": "refund",
                "plan_id": "plan-16541",
                "uuid": "LIC-FAIL-16541",
            })
            .to_string(),
        ))?;
    let resp3 = failing_router.oneshot(req3).await?;
    assert_eq!(resp3.status(), StatusCode::BAD_REQUEST);
    Ok(())
}

/// Paying the last invoice, and opening the invoices page, bring back the subscriptions of a
/// project that owes nothing more: its usage subscription at the prices of this server's own
/// Stripe account, those of its test mode and of its watched tables among them (#16866).
#[tokio::test]
async fn a_reactivated_project_is_billed_at_this_servers_prices() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let plans = test_plans();
    let watched_price = "price_watched_table_a5t507";
    let real_settings = BillingSettings::new(true, "sk_test_a5t507", watched_price);
    let expected_logs_test_price = BillingService::new(real_settings.clone(), None)
        .metered_plan_price_id(ProductType::Logs)?;
    let live_logs_price = BillingService::new(BillingSettings::default(), None)
        .metered_plan_price_id(ProductType::Logs)?;
    assert_ne!(expected_logs_test_price, live_logs_price);

    let mock = MockStripe::default();
    let sub_ended = |id: &str, cus: &str| {
        reply(
            200,
            json!({
                "id": id,
                "customer": cus,
                "status": "canceled",
                "items": { "data": [] }
            }),
        )
    };
    let sub_active = |id: &str, cus: &str| {
        reply(
            200,
            json!({
                "id": id,
                "customer": cus,
                "status": "active",
                "items": { "data": [] }
            }),
        )
    };
    let pm_ok = || {
        list(
            json!([{ "id": "pm_1", "card": { "brand": "visa", "last4": "4242" } }]),
            false,
        )
    };
    mock.on(
        "GET /payment_methods",
        vec![
            // pay_invoice_with_options + change_plan_full (route) + change_plan_full (hook):
            pm_ok(),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            pm_ok(),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            pm_ok(),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /customers/cus_a5t507_route",
        vec![reply(
            200,
            json!({ "id": "cus_a5t507_route", "invoice_settings": { "default_payment_method": "pm_1" } }),
        )],
    );
    mock.on(
        "GET /customers/cus_a5t507_hook",
        vec![reply(
            200,
            json!({ "id": "cus_a5t507_hook", "invoice_settings": { "default_payment_method": "pm_1" } }),
        )],
    );
    mock.on(
        "GET /subscriptions",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_plan_route",
        vec![
            sub_ended("sub_plan_route", "cus_a5t507_route"),
            sub_ended("sub_plan_route", "cus_a5t507_route"),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_met_route",
        vec![
            sub_ended("sub_met_route", "cus_a5t507_route"),
            sub_ended("sub_met_route", "cus_a5t507_route"),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_plan_hook",
        vec![
            sub_ended("sub_plan_hook", "cus_a5t507_hook"),
            sub_ended("sub_plan_hook", "cus_a5t507_hook"),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_met_hook",
        vec![
            sub_ended("sub_met_hook", "cus_a5t507_hook"),
            sub_ended("sub_met_hook", "cus_a5t507_hook"),
        ],
    );
    mock.on(
        "GET /invoices",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /invoices/in_a5t507",
        vec![reply(
            200,
            json!({
                "id": "in_a5t507",
                "customer": "cus_a5t507_route",
                "status": "open",
                "amount_due": 1000,
                "amount_paid": 0,
                "currency": "usd",
                "subscription": "sub_plan_route"
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_a5t507/pay",
        vec![reply(
            200,
            json!({
                "id": "in_a5t507",
                "customer": "cus_a5t507_route",
                "status": "paid",
                "amount_due": 1000,
                "amount_paid": 1000,
                "currency": "usd",
                "subscription": "sub_plan_route"
            }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            sub_active("sub_new_plan_route", "cus_a5t507_route"),
            sub_active("sub_new_met_route", "cus_a5t507_route"),
            sub_active("sub_new_plan_hook", "cus_a5t507_hook"),
            sub_active("sub_new_met_hook", "cus_a5t507_hook"),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_new_plan_route",
        vec![sub_active("sub_new_plan_route", "cus_a5t507_route")],
    );
    mock.on(
        "GET /subscriptions/sub_new_met_route",
        vec![sub_active("sub_new_met_route", "cus_a5t507_route")],
    );
    mock.on(
        "GET /subscriptions/sub_new_plan_hook",
        vec![sub_active("sub_new_plan_hook", "cus_a5t507_hook")],
    );
    mock.on(
        "GET /subscriptions/sub_new_met_hook",
        vec![sub_active("sub_new_met_hook", "cus_a5t507_hook")],
    );

    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_a5t507", Some(base))?.with_retry_scale_ms(1));

    // 1. Route path (`POST /billing/invoice/pay` -> `sync_paid_invoice_state`)
    let proj_route = insert_project(
        &pool,
        "ReactivateRoute",
        Some("cus_a5t507_route"),
        Some("price_growth_m"),
        Some("sub_plan_route"),
        Some("sub_met_route"),
        Some("canceled"),
        Some("canceled"),
        None,
    )
    .await?;
    set_seats(&pool, proj_route, Some(1)).await?;
    let ids = Identities::new();
    let p_str = ids.known_project(&proj_route.to_string());
    let owner_hdr = ids.member(p_str, &["ProjectOwner"])?;
    let api_state = Arc::new(
        PgBillingApiState::new(
            true,
            "whsec",
            Some(Arc::clone(&stripe)),
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_plans(plans.clone())
        .with_billing_settings(real_settings.clone()),
    );
    let router = build_pg_billing_router(api_state, ids.auth());
    let req = Request::builder()
        .method("POST")
        .uri("/billing-invoices/pay")
        .header(owner_hdr.0, owner_hdr.1)
        .header("tenantid", proj_route.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "data": {
                    "paymentProviderInvoiceId": "in_a5t507",
                    "paymentProviderCustomerId": "cus_a5t507_route"
                }
            })
            .to_string(),
        ))?;
    let resp = router.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);

    let route_sub_posts: Vec<_> = mock
        .take_calls()
        .into_iter()
        .filter(|c| c.route() == "POST /subscriptions")
        .collect();
    assert_eq!(
        route_sub_posts.len(),
        2,
        "expected flat + metered subscription creation"
    );
    let route_metered_form = route_sub_posts[1].form();
    assert!(
        route_metered_form
            .iter()
            .any(|(_, v)| v == &expected_logs_test_price),
        "route reactivation must use TEST metered price IDs: {route_metered_form:?}"
    );
    assert!(
        route_metered_form.iter().any(|(_, v)| v == watched_price),
        "route reactivation must include watched_table_price_id: {route_metered_form:?}"
    );

    // 2. Hook path (`BillingInvoiceHooks::on_before_find`)
    let proj_hook = insert_project(
        &pool,
        "ReactivateHook",
        Some("cus_a5t507_hook"),
        Some("price_growth_m"),
        Some("sub_plan_hook"),
        Some("sub_met_hook"),
        Some("canceled"),
        Some("canceled"),
        None,
    )
    .await?;
    set_seats(&pool, proj_hook, Some(1)).await?;
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: Some(Arc::clone(&stripe)),
        plans,
        billing_settings: real_settings,
        ..BillingHookRuntime::default()
    }));
    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, runtime)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let inv_table = find_table(BILLING_INVOICE_TABLE).ok_or("BillingInvoice table")?;
    let mut props = InteractionProps::root();
    props.tenant_id = Some(proj_hook.to_string());
    let _ = svc
        .find_by(inv_table, Map::new(), None, None, 0, 10, &props, false)
        .await?;

    let hook_sub_posts: Vec<_> = mock
        .take_calls()
        .into_iter()
        .filter(|c| c.route() == "POST /subscriptions")
        .collect();
    assert_eq!(
        hook_sub_posts.len(),
        2,
        "expected flat + metered subscription creation"
    );
    let hook_metered_form = hook_sub_posts[1].form();
    assert!(
        hook_metered_form
            .iter()
            .any(|(_, v)| v == &expected_logs_test_price),
        "hook reactivation must use TEST metered price IDs: {hook_metered_form:?}"
    );
    assert!(
        hook_metered_form.iter().any(|(_, v)| v == watched_price),
        "hook reactivation must include watched_table_price_id: {hook_metered_form:?}"
    );
    Ok(())
}

/// A project on `plan_id` whose subscriptions, `<customer>_plan` and `<customer>_usage`, are over.
async fn insert_ended_project(
    pool: &PgPool,
    customer: &str,
    plan_id: Option<&str>,
    seats: Option<i32>,
) -> Result<Uuid, sqlx::Error> {
    let (plan, usage) = (format!("{customer}_plan"), format!("{customer}_usage"));
    let ended = Some("canceled");
    let project_id = insert_project(
        pool,
        customer,
        Some(customer),
        plan_id,
        Some(&plan),
        Some(&usage),
        ended,
        ended,
        None,
    )
    .await?;
    set_seats(pool, project_id, seats).await?;
    Ok(project_id)
}

/// Has `mock` answer that both of `customer`'s subscriptions are `status`, whenever it is asked.
fn subscriptions_are(mock: &MockStripe, customer: &str, status: &str) {
    for kind in ["plan", "usage"] {
        let id = format!("{customer}_{kind}");
        let subscription = json!({ "id": id, "customer": customer, "status": status });
        let answers = vec![reply(200, subscription); 2];
        mock.on(&format!("GET /subscriptions/{id}"), answers);
    }
}

/// The subscription and usage subscription a project names, and their statuses.
type NamedSubscriptions = (
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

async fn named_subscriptions(pool: &PgPool, id: Uuid) -> Result<NamedSubscriptions, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
                  "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await
}

/// Reactivating a project (`ProjectService.reactiveSubscription`, #16866) subscribes it anew for
/// the people it has, and has it name the new subscriptions even when Stripe cannot say yet how
/// one of them is: it would otherwise pay for one nobody knows of, and be subscribed again the
/// next time. When its trial ended stays on record, though that trial is over.
#[tokio::test]
async fn a_reactivated_project_names_its_new_subscriptions() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let trial_ended = now - ChronoDuration::days(300);
    let project_id = insert_ended_project(&pool, "cus_back", Some("price_growth_m"), None).await?;
    sqlx::query(r#"UPDATE "Project" SET "trialEndsAt" = $2 WHERE _id = $1"#)
        .bind(project_id)
        .bind(trial_ended)
        .execute(&pool)
        .await?;
    // Two people, one of them in two of its teams.
    let (one, another) = (Uuid::new_v4(), Uuid::new_v4());
    for (user_id, team) in [(one, 1), (one, 2), (another, 1)] {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $2)
               ON CONFLICT (_id) DO NOTHING"#,
        )
        .bind(user_id)
        .bind(format!("{user_id}@back.test"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(user_id)
        .bind(team == 1)
        .execute(&pool)
        .await?;
    }

    let mock = MockStripe::default();
    subscriptions_are(&mock, "cus_back", "canceled");
    mock.on("GET /invoices", vec![list(json!([]), false)]);
    mock.on(
        "GET /payment_methods",
        vec![list(
            json!([{ "id": "pm_1", "card": { "last4": "4242" } }]),
            false,
        )],
    );
    mock.on(
        "GET /customers/cus_back",
        vec![reply(
            200,
            json!({ "id": "cus_back", "invoice_settings": { "default_payment_method": "pm_1" } }),
        )],
    );
    mock.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_new_plan" })),
            reply(200, json!({ "id": "sub_new_usage" })),
        ],
    );
    // At each of the three requests of all five reads it is given.
    mock.on(
        "GET /subscriptions/sub_new_plan",
        vec![refusal(500, "api_error", None, "try again later"); 15],
    );
    mock.on(
        "GET /subscriptions/sub_new_usage",
        vec![reply(
            200,
            json!({ "id": "sub_new_usage", "status": "active" }),
        )],
    );
    let base = mock.serve().await?;
    let stripe = StripeBillingProvider::new("sk_test_back", Some(base))?.with_retry_scale_ms(1);
    let store = PgBillingStore::new(pool.clone());
    store
        .refresh_subscription_status_with_plans(
            project_id,
            &stripe,
            &test_plans(),
            &BillingSettings::default(),
            &Semaphore::in_process(),
            now,
        )
        .await?;

    let of = |text: &str| Some(text.to_string());
    let named = named_subscriptions(&pool, project_id).await?;
    let (plan, usage) = (of("sub_new_plan"), of("sub_new_usage"));
    assert_eq!(named, (plan, usage, of("active"), of("active")));
    let created: Vec<_> = mock.calls();
    let created = created
        .iter()
        .find(|call| call.route() == "POST /subscriptions")
        .ok_or("nothing was created")?;
    let seats = ("items[0][quantity]".to_string(), "2".to_string());
    assert!(created.form().contains(&seats), "{:?}", created.form());
    let (kept_trial_end, kept_seats): (Option<chrono::DateTime<Utc>>, Option<i32>) =
        sqlx::query_as(
            r#"SELECT "trialEndsAt", "paymentProviderSubscriptionSeats" FROM "Project"
               WHERE _id = $1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
    let in_seconds = |at: chrono::DateTime<Utc>| at.timestamp();
    assert_eq!(
        kept_trial_end.map(in_seconds),
        Some(in_seconds(trial_ended))
    );
    // Its seats are still on their way to Stripe, as another job's to say.
    assert_eq!(kept_seats, None);
    Ok(())
}

/// A lock in Valkey keeps two refreshes of a project apart. While Valkey cannot be asked for it, a
/// project that has paid is served again all the same (`refreshSubscriptionStatus`).
#[tokio::test]
async fn a_project_that_has_paid_is_served_again_while_valkey_gives_no_lock() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let plan = Some("price_growth_m");
    let project_id = insert_ended_project(&pool, "cus_paid", plan, Some(2)).await?;
    let mock = MockStripe::default();
    subscriptions_are(&mock, "cus_paid", "active");
    let stripe = StripeBillingProvider::new("sk_test_paid", Some(mock.serve().await?))?;
    // It knows no lock: it answers every such command with an error.
    let valkey = fake_valkey::start(8, fake_valkey::Info::Answered, fake_valkey::Later::Full);
    let valkey = ValkeyCacheBackend::connect(&valkey.await?).await?;
    let semaphore = Semaphore::from_backend(Some(&valkey));
    PgBillingStore::new(pool.clone())
        .refresh_subscription_status(project_id, &stripe, &semaphore, Utc::now())
        .await?;
    let (_, _, plan, usage) = named_subscriptions(&pool, project_id).await?;
    let active = Some("active");
    assert_eq!((plan.as_deref(), usage.as_deref()), (active, active));
    Ok(())
}

/// A project that does not say what it subscribed to is not subscribed to a guess: it is active
/// again, as it owes nothing, and nothing is created for it. Nor is anything for one whose card
/// failed while Stripe goes on trying it: it is served, and stays past due (#16866).
#[tokio::test]
async fn only_an_ended_subscription_the_project_describes_is_created_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let plan = Some("price_growth_m");
    let without_usage = insert_ended_project(&pool, "cus_no_usage", plan, Some(2)).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderMeteredSubscriptionId" = NULL,
                               "paymentProviderMeteredSubscriptionStatus" = NULL
           WHERE _id = $1"#,
    )
    .bind(without_usage)
    .execute(&pool)
    .await?;
    let without_plan = insert_ended_project(&pool, "cus_no_plan", None, Some(2)).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionId" = NULL,
                               "paymentProviderSubscriptionStatus" = NULL
           WHERE _id = $1"#,
    )
    .bind(without_plan)
    .execute(&pool)
    .await?;
    let unknown = Some("price_of_another_account");
    let projects = [
        ("cus_no_usage", without_usage, "active"),
        ("cus_no_plan", without_plan, "active"),
        (
            "cus_no_seats",
            insert_ended_project(&pool, "cus_no_seats", plan, Some(0)).await?,
            "active",
        ),
        (
            "cus_unnamed_plan",
            insert_ended_project(&pool, "cus_unnamed_plan", None, Some(2)).await?,
            "active",
        ),
        (
            "cus_unknown_plan",
            insert_ended_project(&pool, "cus_unknown_plan", unknown, Some(2)).await?,
            "active",
        ),
        (
            "cus_past_due",
            insert_ended_project(&pool, "cus_past_due", plan, Some(2)).await?,
            "past_due",
        ),
    ];
    let mock = MockStripe::default();
    let stripe = StripeBillingProvider::new("sk_test_guess", Some(mock.serve().await?))?
        .with_retry_scale_ms(1);
    let store = PgBillingStore::new(pool.clone());
    for (customer, project_id, status) in projects {
        let at_stripe = if status == "past_due" {
            status
        } else {
            "canceled"
        };
        subscriptions_are(&mock, customer, at_stripe);
        // It has a card, so nothing at Stripe keeps a guess from being charged.
        let card = json!([{ "id": "pm_1", "card": { "last4": "4242" } }]);
        mock.on("GET /payment_methods", vec![list(card, false)]);
        store
            .refresh_subscription_status_with_plans(
                project_id,
                &stripe,
                &test_plans(),
                &BillingSettings::default(),
                &Semaphore::in_process(),
                Utc::now(),
            )
            .await?;
        let (_, _, stored, stored_usage) = named_subscriptions(&pool, project_id).await?;
        let expected = |id: &Option<String>| id.as_deref().unwrap_or(status) == status;
        assert!(expected(&stored) && expected(&stored_usage), "{customer}");
        let calls = mock.take_calls();
        assert!(calls.iter().all(|call| call.method == "GET"), "{customer}");
        let asked_for_invoices = calls.iter().any(|call| call.path == "/invoices");
        assert_eq!(asked_for_invoices, status == "active", "{customer}");
    }
    Ok(())
}

/// After a payment Stripe is asked how both of the project's subscriptions are. One that cannot
/// be read keeps the status it had, and the other is brought up to date all the same: it does not
/// wait for the hourly check (`syncSubscriptions`, #17389).
#[tokio::test]
async fn a_subscription_that_cannot_be_read_does_not_hold_up_the_other() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let plan = Some("price_growth_m");
    let project_id = insert_ended_project(&pool, "cus_half", plan, Some(2)).await?;
    let mock = MockStripe::default();
    let refused = refusal(400, "invalid_request_error", None, "Not now.");
    mock.on("GET /subscriptions/cus_half_plan", vec![refused]);
    let active = json!({ "id": "cus_half_usage", "customer": "cus_half", "status": "active" });
    mock.on(
        "GET /subscriptions/cus_half_usage",
        vec![reply(200, active)],
    );
    let stripe = StripeBillingProvider::new("sk_test_half", Some(mock.serve().await?))?;
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let secret = "whsec_half";
    let state = PgBillingApiState::new(true, secret, Some(Arc::new(stripe)), store);
    let app = build_pg_billing_router(Arc::new(state), Identities::new().auth());

    let paid = json!({
        "id": "evt_half",
        "type": "invoice.paid",
        "data": { "object": { "id": "in_half", "customer": "cus_half" } }
    });
    let body = serde_json::to_vec(&paid)?;
    let signature = sign_stripe_webhook_payload(&body, secret, Utc::now().timestamp())?;
    let counted = || {
        ou_runtime::app_metrics::access::BILLING_WEBHOOK_COUNT
            .sum_of(&[("billing.event.type", "invoice.paid"), ("outcome", "error")])
    };
    let before = counted();
    let request = Request::post("/billing/webhook")
        .header("stripe-signature", signature)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))?;
    let response = app.oneshot(request).await?;
    // Stripe need not send it again: the hourly check reads the other one.
    assert_eq!(response.status(), StatusCode::OK);
    assert!(counted() > before);
    let (_, _, plan, usage) = named_subscriptions(&pool, project_id).await?;
    assert_eq!(
        (plan.as_deref(), usage.as_deref()),
        (Some("canceled"), Some("active"))
    );
    let both = [
        "GET /subscriptions/cus_half_plan",
        "GET /subscriptions/cus_half_usage",
    ];
    assert_eq!(mock.routes(), both);
    Ok(())
}

/// An invoice is paid, and the database does not take what comes of it. The person reads that it is
/// paid, and the log says what is missing (#17876).
#[tokio::test]
async fn a_payment_that_cannot_be_written_down_is_in_the_log() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let plan = Some("price_growth_m");
    let project_id = insert_ended_project(&pool, "cus_late", plan, Some(2)).await?;
    sqlx::query(
        r#"INSERT INTO "BillingInvoice"
               (_id, version, "projectId", amount, "currencyCode", "downloadableLink", status,
                "paymentProviderCustomerId", "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber")
           VALUES (uuid_generate_v4(), 1, $1, 1000, 'usd', 'https://a', 'open', 'cus_late', 'in_late',
                   NOW(), 'N1')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::raw_sql(
        r#"ALTER TABLE "BillingInvoice" ADD CHECK (status <> 'paid') NOT VALID;
           ALTER TABLE "Project"
               ADD CHECK ("paymentProviderSubscriptionStatus" <> 'active') NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let mock = MockStripe::default();
    subscriptions_are(&mock, "cus_late", "active");
    let open = json!({ "id": "in_late", "customer": "cus_late", "status": "open" });
    mock.on("GET /invoices/in_late", vec![reply(200, open)]);
    let paid = json!({ "id": "in_late", "status": "paid" });
    mock.on("POST /invoices/in_late/pay", vec![reply(200, paid)]);
    mock.customer_holds("cus_late", &["pm_late"]);
    let stripe = StripeBillingProvider::new("sk_test_late", Some(mock.serve().await?))?
        .with_retry_scale_ms(1);
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let state = PgBillingApiState::new(true, "whsec_late", Some(Arc::new(stripe)), store);
    let ids = Identities::new();
    let project = ids.known_project(&project_id.to_string());
    let owner = ids.member(project, &["ProjectOwner"])?;
    let app = build_pg_billing_router(Arc::new(state), ids.auth());

    let (logged, _guard) = Logged::start();
    let body = json!({ "data": { "paymentProviderInvoiceId": "in_late" } });
    let (status, answer) = send(
        &app,
        "POST",
        "/billing-invoices/pay",
        &[owner, tenant(project)],
        Some(serde_json::to_vec(&body)?),
    )
    .await?;
    assert_eq!(
        (status, &answer["status"]),
        (StatusCode::OK, &json!("paid"))
    );
    let after = format!("After a payment of invoice in_late of project {project_id}, ");
    let said = logged.with(&after);
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said[0].contains("the invoice's status could not be written"));
    assert!(said[1].contains("its subscription's status could not be brought up to date"));
    Ok(())
}

/// What is billed by usage is for a project whose cloud marketplace purchase is in force, whatever
/// its plan, or whose plan this server sells. A purchase that is suspended or ended pays for
/// nothing, and neither does a plan the server does not know, whatever card is on file (#17389).
#[tokio::test]
async fn only_a_purchase_in_force_or_a_known_plan_pays_for_usage() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let payg = PgPayAsYouGoService::new(store, None, test_plans());
    let now = Utc::now();
    let (free, growth) = (Some("price_free_m"), Some("price_growth_m"));
    let unknown = Some("price_of_another_account");
    let aws = Some("AWS");
    for (plan, status, marketplace, verdict) in [
        (growth, "active", aws, PaygVerdict::Marketplace),
        (unknown, "past_due", aws, PaygVerdict::Marketplace),
        (growth, "unpaid", aws, PaygVerdict::None),
        (growth, "canceled", aws, PaygVerdict::None),
        (growth, "active", None, PaygVerdict::PaidPlan),
        (free, "active", None, PaygVerdict::PaymentMethod),
        (unknown, "active", None, PaygVerdict::None),
        (Some(""), "active", None, PaygVerdict::None),
        (None, "active", None, PaygVerdict::None),
    ] {
        let name = format!("{plan:?} {status} {marketplace:?}");
        let status = Some(status);
        let id = insert_project(
            &pool,
            &name,
            Some("cus_card"),
            plan,
            None,
            None,
            status,
            status,
            marketplace,
        )
        .await?;
        payg.keep_payment_method(id, true, now).await?;
        let answer = payg.evaluate_verdict(id, true, None, true, now).await?;
        assert_eq!(answer, verdict, "{name}");
    }
    Ok(())
}
