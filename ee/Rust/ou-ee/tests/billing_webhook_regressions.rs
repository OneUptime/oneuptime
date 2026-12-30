//! Regression tests for Stripe billing webhook handling in `ou-ee`:
//! 1. `payment_method.attached` / `payment_method.detached` must refresh via Stripe's
//!    `refresh_kept_payment_method` when a provider is configured (without first stamping
//!    `paymentProviderPaymentMethodReadAt = now` via `apply_webhook_event` and breaking the CAS),
//!    and the provider-less fallback must preserve an existing default payment method.
//! 2. `invoice.payment_failed` / `invoice.paid` must store `amount_due` (not `0` from
//!    `amount_paid`), Stripe's `created` timestamp, Stripe's `status`, and invalidate the
//!    cached invoice list marker.

#[path = "support/identity.rs"]
mod identity;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use identity::Identities;
use ou_billing::BillingProvider;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, PgBillingApiState, PgBillingStore,
    StripeBillingProvider,
};
use ou_runtime::app_metrics::access::BILLING_WEBHOOK_COUNT;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::IntoFuture;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WEBHOOK_SECRET: &str = "whsec_billing_webhook_regressions";

#[derive(Clone, Default)]
struct FakeStripe {
    cards_by_customer: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

impl FakeStripe {
    fn set_cards(&self, customer: &str, cards: &[&str]) {
        self.cards_by_customer.lock().insert(
            customer.to_string(),
            cards.iter().map(|id| (*id).to_string()).collect(),
        );
    }

    async fn serve(&self) -> Result<String, std::io::Error> {
        let app = Router::new()
            .fallback(fake_stripe_handler)
            .with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{addr}/v1"))
    }
}

async fn fake_stripe_handler(State(stripe): State<FakeStripe>, request: Request) -> Response {
    let path = request.uri().path();
    let query = request.uri().query().unwrap_or_default();
    if path == "/v1/payment_methods" {
        let params: HashMap<String, String> = url::form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        let customer = params
            .get("customer")
            .map(String::as_str)
            .unwrap_or_default();
        let is_card = params.get("type").is_some_and(|kind| kind == "card");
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
    if let Some(sub_id) = path.strip_prefix("/v1/subscriptions/") {
        return (
            StatusCode::OK,
            json!({ "id": sub_id, "status": "past_due", "customer": "cus_inv_reg" }).to_string(),
        )
            .into_response();
    }
    if path == "/v1/invoices" {
        return (
            StatusCode::OK,
            json!({ "object": "list", "data": [], "has_more": false }).to_string(),
        )
            .into_response();
    }
    (StatusCode::OK, json!({}).to_string()).into_response()
}

async fn insert_project(
    pool: &PgPool,
    name: &str,
    customer_id: &str,
    subscription_id: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let slug = format!("slug-{}", id.simple());
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId",
            "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, $2, $3, $4, $5, 'active')"#,
    )
    .bind(id)
    .bind(name)
    .bind(slug)
    .bind(customer_id)
    .bind(subscription_id)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn post_webhook(app: &Router, payload: Value) -> TestResult<StatusCode> {
    let body = serde_json::to_vec(&payload)?;
    let sig = sign_stripe_webhook_payload(&body, WEBHOOK_SECRET, Utc::now().timestamp())?;
    let request = Request::builder()
        .method("POST")
        .uri("/billing/webhook")
        .header("content-type", "application/json")
        .header("stripe-signature", sig)
        .body(Body::from(body))?;
    let response = app.clone().oneshot(request).await?;
    Ok(response.status())
}

#[tokio::test]
async fn payment_method_webhooks_refresh_from_provider_without_poisoning_project_flag() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_id = insert_project(&pool, "PM Regression", "cus_pm_reg", None).await?;
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let old_read_at = Utc::now() - ChronoDuration::hours(1);

    // Seed one local payment method row while Stripe actually holds a different card.
    store
        .upsert_payment_method(
            project_id,
            "cus_pm_reg",
            "pm_only_local",
            "card",
            "1111",
            true,
            old_read_at,
        )
        .await?;

    let stripe = FakeStripe::default();
    stripe.set_cards("cus_pm_reg", &["pm_still_on_stripe"]);
    let provider: Arc<dyn BillingProvider> = Arc::new(
        StripeBillingProvider::new("sk_test_pm_reg", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1),
    );
    let state = Arc::new(
        PgBillingApiState::new(true, WEBHOOK_SECRET, Some(provider), Arc::clone(&store))
            .with_cache(Some(Arc::clone(&cache))),
    );
    let app = build_pg_billing_router(state, Identities::new().auth());

    // 1. payment_method.detached for the only local row while Stripe still has another card:
    //    Project.paymentProviderHasPaymentMethod MUST remain true and read_at must advance.
    let status = post_webhook(
        &app,
        json!({
            "id": "evt_pm_detach_stale_local",
            "type": "payment_method.detached",
            "data": {
                "object": { "id": "pm_only_local" },
                "previous_attributes": { "customer": "cus_pm_reg" }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (has_pm, read_at): (Option<bool>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(has_pm, Some(true));
    assert!(read_at.is_some_and(|ts| ts > old_read_at));

    // 2. Out-of-order payment_method.attached when Stripe reports NO payment methods:
    //    Project.paymentProviderHasPaymentMethod MUST become false (not poisoned to true).
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderHasPaymentMethod" = true,
               "paymentProviderPaymentMethodReadAt" = $2
           WHERE _id = $1"#,
    )
    .bind(project_id)
    .bind(old_read_at)
    .execute(&pool)
    .await?;
    stripe.set_cards("cus_pm_reg", &[]);

    let status = post_webhook(
        &app,
        json!({
            "id": "evt_pm_attach_out_of_order",
            "type": "payment_method.attached",
            "data": {
                "object": {
                    "id": "pm_already_detached",
                    "customer": "cus_pm_reg",
                    "type": "card",
                    "card": { "last4": "4242" }
                }
            }
        }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (has_pm, read_at): (Option<bool>, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(has_pm, Some(false));
    assert!(read_at.is_some_and(|ts| ts > old_read_at));

    // 3. Unknown customer and missing customer with a provider are counted as ignored.
    let ignored_before = BILLING_WEBHOOK_COUNT.sum_of(&[
        ("billing.event.type", "payment_method.attached"),
        ("outcome", "ignored"),
    ]);
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_pm_unknown_cust",
                "type": "payment_method.attached",
                "data": { "object": { "id": "pm_u", "customer": "cus_does_not_exist" } }
            }),
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_pm_missing_cust",
                "type": "payment_method.attached",
                "data": { "object": { "id": "pm_no_cust" } }
            }),
        )
        .await?,
        StatusCode::OK
    );
    assert_eq!(
        BILLING_WEBHOOK_COUNT.sum_of(&[
            ("billing.event.type", "payment_method.attached"),
            ("outcome", "ignored"),
        ]),
        ignored_before + 2.0
    );

    Ok(())
}

#[tokio::test]
async fn payment_method_attached_fallback_without_provider_preserves_existing_default() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_id = insert_project(&pool, "PM Fallback", "cus_pm_fallback", None).await?;
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let state = Arc::new(PgBillingApiState::new(
        true,
        WEBHOOK_SECRET,
        None,
        Arc::clone(&store),
    ));
    let app = build_pg_billing_router(state, Identities::new().auth());

    // First attached payment method becomes default.
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_pm_first",
                "type": "payment_method.attached",
                "data": {
                    "object": {
                        "id": "pm_first",
                        "customer": "cus_pm_fallback",
                        "type": "card",
                        "card": { "last4": "4242" }
                    }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );
    // Second attached payment method must NOT unconditionally mark itself default.
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_pm_second",
                "type": "payment_method.attached",
                "data": {
                    "object": {
                        "id": "pm_second",
                        "customer": "cus_pm_fallback",
                        "type": "card",
                        "card": { "last4": "5555" }
                    }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );

    let methods: Vec<(String, Option<bool>)> = sqlx::query_as(
        r#"SELECT "paymentProviderPaymentMethodId", "isDefault"
           FROM "BillingPaymentMethod"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(methods.len(), 2);
    let first = methods
        .iter()
        .find(|(id, _)| id == "pm_first")
        .ok_or("missing pm_first")?;
    let second = methods
        .iter()
        .find(|(id, _)| id == "pm_second")
        .ok_or("missing pm_second")?;
    assert_eq!(first.1, Some(true));
    assert_eq!(second.1, Some(false));

    // Re-delivering payment_method.attached for the existing default keeps it default.
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_pm_first_again",
                "type": "payment_method.attached",
                "data": {
                    "object": {
                        "id": "pm_first",
                        "customer": "cus_pm_fallback",
                        "type": "card",
                        "card": { "last4": "4242" }
                    }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );
    let first_default: Option<bool> = sqlx::query_scalar(
        r#"SELECT "isDefault" FROM "BillingPaymentMethod"
           WHERE "projectId" = $1 AND "paymentProviderPaymentMethodId" = 'pm_first' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(first_default, Some(true));

    Ok(())
}

#[tokio::test]
async fn invoice_webhooks_preserve_amount_due_created_status_and_invalidate_list_cache(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };

    let project_id = insert_project(
        &pool,
        "Invoice Regression",
        "cus_inv_reg",
        Some("sub_inv_reg"),
    )
    .await?;
    let store = Arc::new(PgBillingStore::new(pool));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let stripe = FakeStripe::default();
    let provider: Arc<dyn BillingProvider> = Arc::new(
        StripeBillingProvider::new("sk_test_inv_reg", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1),
    );
    let state = Arc::new(
        PgBillingApiState::new(true, WEBHOOK_SECRET, Some(provider), Arc::clone(&store))
            .with_cache(Some(Arc::clone(&cache))),
    );
    let app = build_pg_billing_router(state, Identities::new().auth());

    let expected_created = DateTime::from_timestamp(1_700_000_000, 0).ok_or("valid timestamp")?;

    // Prime the 5-minute invoice list freshness marker.
    PgBillingStore::remember_invoice_list_read(Some(cache.as_ref()), project_id, Utc::now()).await;
    assert!(PgBillingStore::was_invoice_list_read_recently(Some(cache.as_ref()), project_id).await);

    // 1. invoice.payment_failed sends amount_paid=0, amount_due=9900, created=1700000000,
    //    and a Stripe status such as "uncollectible".
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_inv_failed_reg",
                "type": "invoice.payment_failed",
                "data": {
                    "object": {
                        "id": "in_failed_reg",
                        "customer": "cus_inv_reg",
                        "subscription": "sub_inv_reg",
                        "amount_paid": 0,
                        "amount_due": 9900,
                        "created": 1_700_000_000,
                        "status": "uncollectible",
                        "currency": "usd",
                        "invoice_pdf": "https://stripe.test/in_failed_reg.pdf",
                        "number": "INV-FAIL-1"
                    }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );

    assert!(
        !PgBillingStore::was_invoice_list_read_recently(Some(cache.as_ref()), project_id).await,
        "invoice.payment_failed must invalidate invoice list cache"
    );

    let invoices = store.list_invoices(project_id).await?;
    assert_eq!(invoices.len(), 1);
    assert!((invoices[0].amount - 9900.0).abs() < 1e-6);
    assert_eq!(invoices[0].status, "uncollectible");
    assert_eq!(invoices[0].invoice_date, Some(expected_created));

    // 2. Re-prime cache and send invoice.paid; cache must be invalidated and status updated.
    PgBillingStore::remember_invoice_list_read(Some(cache.as_ref()), project_id, Utc::now()).await;
    assert!(PgBillingStore::was_invoice_list_read_recently(Some(cache.as_ref()), project_id).await);
    assert_eq!(
        post_webhook(
            &app,
            json!({
                "id": "evt_inv_paid_reg",
                "type": "invoice.paid",
                "data": {
                    "object": {
                        "id": "in_failed_reg",
                        "customer": "cus_inv_reg",
                        "subscription": "sub_inv_reg",
                        "amount_paid": 9900,
                        "amount_due": 9900,
                        "created": 1_700_000_000,
                        "status": "paid",
                        "currency": "usd",
                        "invoice_pdf": "https://stripe.test/in_failed_reg.pdf",
                        "number": "INV-FAIL-1"
                    }
                }
            }),
        )
        .await?,
        StatusCode::OK
    );

    assert!(
        !PgBillingStore::was_invoice_list_read_recently(Some(cache.as_ref()), project_id).await,
        "invoice.paid must invalidate invoice list cache"
    );
    let invoices = store.list_invoices(project_id).await?;
    assert_eq!(invoices.len(), 1);
    assert!((invoices[0].amount - 9900.0).abs() < 1e-6);
    assert_eq!(invoices[0].status, "paid");
    assert_eq!(invoices[0].invoice_date, Some(expected_created));

    Ok(())
}
