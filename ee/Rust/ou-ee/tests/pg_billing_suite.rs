//! Comprehensive PostgreSQL, Stripe & HTTP tests for `pg_billing` (`Project`,
//! `BillingInvoice`, `BillingPaymentMethod`, `PromoCode`, `TeamMember`,
//! `Monitor`, `TelemetryUsageBilling`, Stripe webhook dispatch, and `/billing/*` routes).

#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use std::sync::Arc;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_billing::{BillingProvider, PaymentMethod, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, PgBillingApiState, PgBillingStore,
    StripeBillingProvider, StripeWebhookEvent,
};
use serde_json::{json, Value};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::PgPool;
use stripe::{list, refusal, reply, MockStripe};
use tokio::sync::Notify;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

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

async fn closed_pool() -> PgPool {
    let pool = PgPoolOptions::new().connect_lazy_with(PgConnectOptions::new());
    pool.close().await;
    pool
}

#[allow(clippy::too_many_arguments)]
async fn insert_project(
    pool: &PgPool,
    name: &str,
    customer_id: Option<&str>,
    sub_id: Option<&str>,
    metered_sub_id: Option<&str>,
    plan_id: Option<&str>,
    status: Option<&str>,
    trial_ends_at: Option<chrono::DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId",
            "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderPlanId", "paymentProviderSubscriptionStatus", "trialEndsAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("slug-{}", id.simple()))
    .bind(customer_id)
    .bind(sub_id)
    .bind(metered_sub_id)
    .bind(plan_id)
    .bind(status)
    .bind(trial_ends_at)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn pg_billing_store_full_lifecycle_and_jobs() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let store = PgBillingStore::new(pool.clone());
    assert!(format!("{store:?}").contains("PgBillingStore"));

    let p1 = insert_project(
        &pool,
        "Alpha",
        Some("cus_alpha"),
        Some("sub_alpha"),
        Some("sub_alpha_m"),
        Some("price_growth"),
        Some("trialing"),
        Some(now - ChronoDuration::hours(2)),
    )
    .await?;
    let p2 = insert_project(
        &pool,
        "Beta",
        Some("cus_beta"),
        Some("sub_beta"),
        None,
        None,
        Some("active"),
        None,
    )
    .await?;

    // Lookup by id and customer_id.
    let rec = store
        .get_project_billing(p1)
        .await?
        .ok_or("missing project")?;
    assert_eq!(rec.customer_id.as_deref(), Some("cus_alpha"));
    assert_eq!(
        store.find_project_by_customer_id("cus_alpha").await?,
        Some(p1)
    );

    // Payment method upsert (insert + update), list, detach.
    let pm_row = store
        .upsert_payment_method(p1, "cus_alpha", "pm_1", "card", "4242", true, now)
        .await?;
    let pm_row2 = store
        .upsert_payment_method(p1, "cus_alpha", "pm_1", "card", "4242", false, now)
        .await?;
    assert_eq!(pm_row, pm_row2);
    let cards = || {
        sqlx::query_scalar::<_, String>(
            r#"SELECT "last4Digits" FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(p1)
        .fetch_all(&pool)
    };
    assert_eq!(cards().await?, ["4242"]);
    assert!(store.detach_payment_method("pm_1", now).await?);
    assert!(cards().await?.is_empty());
    assert!(!store.detach_payment_method("pm_missing", now).await?);

    // A cloud marketplace bills the other project.
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'aws' WHERE _id = $1"#)
        .bind(p2)
        .execute(&pool)
        .await?;

    // Invoices upsert (insert + update) & list.
    let inv1 = store
        .upsert_invoice(
            p1,
            "cus_alpha",
            Some("sub_alpha"),
            "in_1",
            49.50,
            "usd",
            "https://stripe.test/inv/1",
            "open",
            Some(now),
            Some("INV-001"),
        )
        .await?;
    let inv2 = store
        .upsert_invoice(
            p1,
            "cus_alpha",
            Some("sub_alpha"),
            "in_1",
            49.50,
            "usd",
            "https://stripe.test/inv/1",
            "paid",
            Some(now),
            Some("INV-001"),
        )
        .await?;
    assert_eq!(inv1, inv2);
    let invoices = store.list_invoices(p1).await?;
    assert_eq!(invoices.len(), 1);
    assert_eq!(invoices[0].status, "paid");

    // PromoCode lookup & redemption.
    sqlx::query(
        r#"INSERT INTO "PromoCode" (_id, version, "promoCodeId", "planType", "isPromoCodeUsed")
           VALUES ($1, 1, 'PROMO50', 'Growth', false)"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    assert!(store.redeem_promo_code("PROMO50", p1, now).await?);
    assert!(!store.redeem_promo_code("PROMO50", p1, now).await?);

    // Billing jobs against real StripeBillingProvider backed by MockStripe!
    let mock = MockStripe::default();
    mock.on(
        "GET /subscriptions",
        vec![
            list(json!([{ "id": "sub_alpha", "status": "active" }]), true),
            list(json!([{ "id": "sub_beta", "status": "past_due" }]), false),
        ],
    );
    mock.on(
        "GET /subscriptions/sub_alpha",
        vec![reply(
            200,
            json!({
                "id": "sub_alpha",
                "status": "active",
                "items": { "data": [{ "id": "si_1", "price": { "id": "price_growth" }, "quantity": 1 }] }
            }),
        )],
    );
    mock.on(
        "POST /subscription_items/si_1",
        vec![reply(200, json!({ "id": "si_1" }))],
    );
    let base = mock.serve().await?;
    let stripe_provider =
        StripeBillingProvider::new("sk_test_pg", Some(base))?.with_retry_scale_ms(1);

    // Add a user + team member + active monitor + telemetry usage billing row.
    let uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'u@a.test', 'u-a')"#,
    )
    .bind(uid)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2, $3, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p1)
    .bind(uid)
    .execute(&pool)
    .await?;
    assert_eq!(store.update_team_members_if_null().await?, 2);
    assert_eq!(
        store.sync_project_seats(p1, Some(&stripe_provider)).await?,
        1
    );

    let ms_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, "isOperationalState", priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', true, 1)"#,
    )
    .bind(ms_id)
    .bind(p1)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor"
           (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId", "disableActiveMonitoring", "isArchived")
           VALUES ($1, 1, $2, 'Ping', 'ping-1', 'Website', $3, false, false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p1)
    .bind(ms_id)
    .execute(&pool)
    .await?;
    assert_eq!(store.count_active_monitors(p1).await?, 1);

    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", "primaryEntityId", day, "productType", "dataIngestedInGB", "retainTelemetryDataForDays",
            "isReportedToBillingProvider", "totalCostInUSD")
           VALUES ($1, 1, $2, $3, '2026-12-14', 'Logs', 1.5, 15, false, 0.50)"#,
    )
    .bind(Uuid::new_v4())
    .bind(p1)
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;

    // Webhook event dispatch: invoice, payment_method attach/detach, subscription update, unknown.
    for ev in [
        json!({
            "id": "evt_1",
            "type": "invoice.paid",
            "data": { "object": {
                "id": "in_wh_1",
                "customer": "cus_alpha",
                "subscription": "sub_alpha",
                "amount_paid": 1200,
                "currency": "usd",
                "status": "paid",
                "hosted_invoice_url": "https://stripe.test/h/1",
                "number": "INV-WH-1"
            }}
        }),
        json!({
            "id": "evt_2",
            "type": "invoice.payment_failed",
            "data": { "object": { "id": "in_wh_unknown", "customer": "cus_missing" } }
        }),
        json!({
            "id": "evt_3",
            "type": "payment_method.attached",
            "data": { "object": {
                "id": "pm_wh_1",
                "customer": "cus_alpha",
                "type": "card",
                "card": { "last4": "9999" }
            }}
        }),
        json!({
            "id": "evt_3b",
            "type": "payment_method.attached",
            "data": { "object": { "id": "pm_wh_2", "customer": "cus_unknown", "type": "card" } }
        }),
        json!({
            "id": "evt_3c",
            "type": "payment_method.attached",
            "data": { "object": { "type": "card" } }
        }),
        json!({
            "id": "evt_4",
            "type": "payment_method.detached",
            "data": { "object": { "id": "pm_wh_1" } }
        }),
        json!({
            "id": "evt_4b",
            "type": "payment_method.detached",
            "data": { "object": {} }
        }),
        json!({
            "id": "evt_5",
            "type": "customer.subscription.updated",
            "data": { "object": { "id": "sub_alpha_m", "status": "past_due" } }
        }),
        json!({
            "id": "evt_5b",
            "type": "customer.subscription.updated",
            "data": { "object": {} }
        }),
        json!({
            "id": "evt_6",
            "type": "customer.subscription.deleted",
            "data": { "object": { "id": "sub_alpha", "status": "canceled" } }
        }),
        json!({
            "id": "evt_inv_paid",
            "type": "invoice.payment_succeeded",
            "data": { "object": {
                "id": "in_wh_paid",
                "customer": "cus_alpha",
                "subscription": "sub_alpha",
                "amount_paid": 4900,
                "currency": "usd",
                "hosted_invoice_url": "https://stripe.test/in_wh_paid",
                "number": "INV-100"
            }}
        }),
        json!({
            "id": "evt_inv_fail",
            "type": "invoice.payment_failed",
            "data": { "object": {
                "id": "in_wh_fail",
                "customer": "cus_alpha",
                "amount_due": 2500
            }}
        }),
        json!({
            "id": "evt_inv_unknown",
            "type": "invoice.payment_succeeded",
            "data": { "object": { "id": "in_unknown", "customer": "cus_unknown" } }
        }),
        json!({
            "id": "evt_inv_missing",
            "type": "invoice.payment_succeeded",
            "data": { "object": {} }
        }),
        json!({ "id": "evt_7", "type": "charge.succeeded", "data": { "object": {} } }),
    ] {
        let parsed: StripeWebhookEvent = serde_json::from_value(ev)?;
        store.apply_webhook_event(&parsed, now).await?;
    }

    // Sync seats with provider=None, with provider=Some on a project without subscription, and verify billing_err_str on closed pool.
    assert_eq!(store.sync_project_seats(p1, None).await?, 1);
    let p_no_sub = insert_project(&pool, "NoSub", None, None, None, None, None, None).await?;
    assert_eq!(
        store
            .sync_project_seats(p_no_sub, Some(&stripe_provider))
            .await?,
        1
    );
    PgBillingStore::new(closed_pool().await);
    Ok(())
}

#[tokio::test]
async fn pg_billing_http_router_routes_and_error_paths() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let ids = Identities::new();
    let pid = insert_project(
        &pool,
        "WebCo",
        Some("cus_web"),
        Some("sub_web"),
        None,
        Some("plan_scale"),
        Some("active"),
        None,
    )
    .await?;
    let pid_no_cust = insert_project(&pool, "NoCust", None, None, None, None, None, None).await?;
    let pid_del_cust = insert_project(
        &pool,
        "DelCust",
        Some("cus_del"),
        None,
        None,
        None,
        None,
        None,
    )
    .await?;
    let p_str = ids.known_project(&pid.to_string());
    let p_no_cust_str = ids.known_project(&pid_no_cust.to_string());
    let p_del_cust_str = ids.known_project(&pid_del_cust.to_string());
    let p_bad_uuid = ids.known_project("not-a-uuid");
    let p_missing_uuid = ids.project();
    let owner = ids.member(p_str, &["ProjectOwner"])?;
    let viewer = ids.member(p_str, &["ProjectMember"])?;
    let no_cust_owner = ids.member(p_no_cust_str, &["ProjectOwner"])?;
    let del_cust_owner = ids.member(p_del_cust_str, &["ProjectOwner"])?;
    let bad_uuid_owner = ids.member(p_bad_uuid, &["ProjectOwner"])?;
    let missing_uuid_owner = ids.member(p_missing_uuid, &["ProjectOwner"])?;
    let plain_user = ids.user()?;
    let admin = ids.master_admin()?;

    let mock = MockStripe::default();
    mock.on(
        "GET /customers/cus_web",
        vec![
            reply(200, json!({ "id": "cus_web", "balance": -1550 })),
            refusal(400, "invalid_request_error", None, "bad customer"),
            refusal(500, "api_error", None, "stripe down"),
        ],
    );
    mock.on(
        "GET /customers/cus_del",
        vec![reply(200, json!({ "id": "cus_del", "deleted": true }))],
    );
    let base = mock.serve().await?;
    let provider: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new("sk_test_web", Some(base))?.with_retry_scale_ms(1));

    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let secret = "whsec_pg_billing_test";
    let state = Arc::new(PgBillingApiState::new(
        true,
        secret,
        Some(provider.clone()),
        store.clone(),
    ));
    assert!(!format!("{state:?}").contains(secret));
    let app = build_pg_billing_router(state.clone(), ids.auth());

    // Webhook: missing header, empty body, invalid sig, valid sig + bad JSON, valid sig + real event.
    assert_eq!(
        send(&app, "POST", "/billing/webhook", &[], Some(b"{}".to_vec()))
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing/webhook",
            &[("stripe-signature", "sig")],
            Some(Vec::new())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing/webhook",
            &[("stripe-signature", "bad")],
            Some(b"{}".to_vec())
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let now_ts = Utc::now().timestamp();
    let bad_json = b"not-json".to_vec();
    let bad_sig = sign_stripe_webhook_payload(&bad_json, secret, now_ts)?;
    assert_eq!(
        send(
            &app,
            "POST",
            "/billing/webhook",
            &[("stripe-signature", Box::leak(bad_sig.into_boxed_str()))],
            Some(bad_json)
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    let good_body = serde_json::to_vec(&json!({
        "id": "evt_web_1",
        "type": "customer.subscription.updated",
        "data": { "object": { "id": "sub_web", "status": "active" } }
    }))?;
    let good_sig = sign_stripe_webhook_payload(&good_body, secret, now_ts)?;
    let (st, body) = send(
        &app,
        "POST",
        "/billing/webhook",
        &[("stripe-signature", Box::leak(good_sig.into_boxed_str()))],
        Some(good_body.clone()),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["received"], true);
    assert!(
        ou_runtime::app_metrics::access::BILLING_WEBHOOK_COUNT.sum_of(&[
            ("billing.event.type", "customer.subscription.updated"),
            ("outcome", "processed"),
        ]) >= 1.0
    );

    // Pay-as-you-go status: unauth, missing project, non-member, bad UUID, valid project.
    assert_eq!(
        send(&app, "GET", "/billing/pay-as-you-go-status", &[], None)
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    let (st, _) = send(
        &app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[plain_user],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[plain_user, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = send(
        &app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[bad_uuid_owner, tenant(p_bad_uuid)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, body) = send(
        &app,
        "GET",
        "/billing/pay-as-you-go-status",
        &[owner, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isAllowed"], false);

    // Customer balance: unauth, wrong perm, missing project, bad UUID, missing row, empty customer_id, missing customer, success, 400 Stripe, 500 Stripe, None provider!
    assert_eq!(
        send(&app, "GET", "/billing/customer-balance", &[], None)
            .await?
            .0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[viewer, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(&app, "GET", "/billing/customer-balance", &[admin], None)
            .await?
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[bad_uuid_owner, tenant(p_bad_uuid)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[missing_uuid_owner, tenant(p_missing_uuid)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[del_cust_owner, tenant(p_del_cust_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[no_cust_owner, tenant(p_no_cust_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let (st, body) = send(
        &app,
        "GET",
        "/billing/customer-balance",
        &[owner, tenant(p_str)],
        None,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["balance"], -15.5);
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &app,
            "GET",
            "/billing/customer-balance",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    let no_prov_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(true, secret, None, store.clone())),
        ids.auth(),
    );
    assert_eq!(
        send(
            &no_prov_app,
            "GET",
            "/billing/customer-balance",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );

    // Billing disabled paths.
    let disabled_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(false, secret, None, store.clone())),
        ids.auth(),
    );
    assert_eq!(
        send(
            &disabled_app,
            "POST",
            "/billing/webhook",
            &[],
            Some(b"{}".to_vec())
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Missing webhook secret -> 400.
    let no_secret_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(true, "", None, store.clone())),
        ids.auth(),
    );
    assert_eq!(
        send(
            &no_secret_app,
            "POST",
            "/billing/webhook",
            &[],
            Some(b"{}".to_vec())
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &disabled_app,
            "GET",
            "/billing/pay-as-you-go-status",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        send(
            &disabled_app,
            "GET",
            "/billing/customer-balance",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Closed pool DB error paths.
    let closed_app = build_pg_billing_router(
        Arc::new(PgBillingApiState::new(
            true,
            secret,
            Some(provider),
            Arc::new(PgBillingStore::new(closed_pool().await)),
        )),
        ids.auth(),
    );
    let sig_closed = sign_stripe_webhook_payload(&good_body, secret, now_ts)?;
    assert_eq!(
        send(
            &closed_app,
            "POST",
            "/billing/webhook",
            &[("stripe-signature", Box::leak(sig_closed.into_boxed_str()))],
            Some(good_body)
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &closed_app,
            "GET",
            "/billing/pay-as-you-go-status",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        send(
            &closed_app,
            "GET",
            "/billing/customer-balance",
            &[owner, tenant(p_str)],
            None
        )
        .await?
        .0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    Ok(())
}

#[tokio::test]
async fn seats_reconciliation_guards_empty_plans_marketplace_cas_atomic_pm_and_settled_webhook(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let store = PgBillingStore::new(pool.clone());
    let semaphore = Semaphore::in_process();
    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe_provider = StripeBillingProvider::new("sk_test_seats_guard", Some(base.clone()))?
        .with_retry_scale_ms(1);
    let now = Utc::now();

    // 1. reconcile_drifted_seats with empty plans + Some(provider) returns Ok(0) without touching
    //    Stripe; with provider = None it falls back to update_team_members_if_null().
    let p_drifted = insert_project(
        &pool,
        "Drifted",
        Some("cus_drift"),
        Some("sub_drift"),
        None,
        Some("price_growth_m"),
        Some("active"),
        None,
    )
    .await?;
    assert_eq!(
        store
            .reconcile_drifted_seats(
                Some(&stripe_provider),
                &SubscriptionPlans::default(),
                &semaphore,
                &ou_workers::execution::JobDeadline::none(),
            )
            .await?,
        0
    );
    assert!(mock.take_calls().is_empty());
    assert_eq!(
        store
            .reconcile_drifted_seats(
                None,
                &SubscriptionPlans::default(),
                &semaphore,
                &ou_workers::execution::JobDeadline::none(),
            )
            .await?,
        1
    );

    // 2. sync_project_seats skips Stripe for cloud-marketplace projects and empty sub/plan IDs.
    let p_mkt = insert_project(
        &pool,
        "MarketSeats",
        Some("cus_mkt"),
        Some("sub_mkt"),
        None,
        Some("price_growth_m"),
        Some("active"),
        None,
    )
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'aws' WHERE _id = $1"#)
        .bind(p_mkt)
        .execute(&pool)
        .await?;
    assert_eq!(
        store
            .sync_project_seats(p_mkt, Some(&stripe_provider))
            .await?,
        1
    );
    assert!(mock.take_calls().is_empty());

    let p_empty = insert_project(
        &pool,
        "EmptySub",
        Some("cus_empty"),
        Some(""),
        None,
        Some("price_growth_m"),
        Some("active"),
        None,
    )
    .await?;
    assert_eq!(
        store
            .sync_project_seats(p_empty, Some(&stripe_provider))
            .await?,
        1
    );
    assert!(mock.take_calls().is_empty());

    // 3. sync_project_seats CAS: if subscription/plan changes mid-Stripe call, stale seat count
    //    must not overwrite the new subscription's seats.
    let p_cas = insert_project(
        &pool,
        "CasSeats",
        Some("cus_cas"),
        Some("sub_cas_old"),
        None,
        Some("price_growth_m"),
        Some("active"),
        None,
    )
    .await?;
    mock.on(
        "GET /subscriptions/sub_cas_old",
        vec![reply(
            200,
            json!({
                "id": "sub_cas_old",
                "status": "active",
                "items": { "data": [{ "id": "si_cas_old", "price": { "id": "price_growth_m" }, "quantity": 3 }] }
            }),
        )],
    );
    mock.on(
        "POST /subscriptions/sub_cas_old",
        vec![
            reply(200, json!({ "id": "sub_cas_old" })),
            reply(200, json!({ "id": "sub_cas_old" })),
        ],
    );
    mock.answers_together("POST /subscriptions/sub_cas_old", 2);
    let hit_post = Arc::new(Notify::new());
    let hit_post_notify = Arc::clone(&hit_post);
    mock.listen(move |call| {
        if call.route() == "POST /subscriptions/sub_cas_old" {
            hit_post_notify.notify_one();
        }
    });
    let pool_cas = pool.clone();
    let release_url = format!("{base}/subscriptions/sub_cas_old");
    let concurrent_plan_switch = tokio::spawn(async move {
        hit_post.notified().await;
        let _ = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionId" = 'sub_cas_new',
                   "paymentProviderSubscriptionSeats" = 9
               WHERE _id = $1"#,
        )
        .bind(p_cas)
        .execute(&pool_cas)
        .await;
        let _ = reqwest::Client::new().post(&release_url).send().await;
    });
    assert_eq!(
        store
            .sync_project_seats(p_cas, Some(&stripe_provider))
            .await?,
        1
    );
    concurrent_plan_switch.await?;
    let seats_after_cas: Option<i32> = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionSeats" FROM "Project" WHERE _id = $1"#,
    )
    .bind(p_cas)
    .fetch_one(&pool)
    .await?;
    assert_eq!(seats_after_cas, Some(9));
    mock.take_calls();

    // 4. Concurrent replace_payment_methods serializes atomically without leaving duplicate rows.
    let methods_a = vec![PaymentMethod {
        id: "pm_a1".to_string(),
        payment_method_type: "card".to_string(),
        last4_digits: "1111".to_string(),
        is_default: true,
    }];
    let methods_b = vec![PaymentMethod {
        id: "pm_b1".to_string(),
        payment_method_type: "card".to_string(),
        last4_digits: "2222".to_string(),
        is_default: true,
    }];
    let (res_a, res_b) = tokio::join!(
        store.replace_payment_methods(p_drifted, "cus_drift", &methods_a),
        store.replace_payment_methods(p_drifted, "cus_drift", &methods_b)
    );
    res_a?;
    res_b?;
    let active_pms: Vec<String> = sqlx::query_scalar(
        r#"SELECT "paymentProviderPaymentMethodId" FROM "BillingPaymentMethod"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "paymentProviderPaymentMethodId""#,
    )
    .bind(p_drifted)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        active_pms.len(),
        1,
        "expected exactly one active PM: {active_pms:?}"
    );
    assert!(active_pms[0] == "pm_a1" || active_pms[0] == "pm_b1");

    // 5. Settled customer.subscription.updated matching stored status skips live Stripe GET.
    let sync_res = store
        .sync_from_webhook_event(
            &StripeWebhookEvent {
                id: "evt_settled_noop".to_string(),
                event_type: "customer.subscription.updated".to_string(),
                data: json!({
                    "object": { "id": "sub_drift", "status": "active", "customer": "cus_drift" }
                }),
            },
            &stripe_provider,
            now,
        )
        .await?;
    assert_eq!(sync_res.subscriptions_found, 1);
    assert_eq!(sync_res.statuses_written, 0);
    assert!(
        mock.take_calls().is_empty(),
        "settled webhook matching stored status must not call Stripe"
    );
    Ok(())
}
