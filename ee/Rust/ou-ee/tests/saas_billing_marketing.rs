//! Full coverage + live PostgreSQL + mock Stripe/PostHog/GA4 effect tests for
//! `StripeBillingProvider::{list_paid_invoices, was_subscription_replaced}`,
//! `has_just_stopped_billing`, and `SaasBillingMarketingSink` (`#14695`, `#15568`).

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{Duration as ChronoDuration, Utc};
use hmac::{Hmac, Mac};
use ou_billing::SubscriptionPlans;
use ou_domain_core::saas_analytics::{
    GoogleAnalyticsMpClient, GoogleAnalyticsMpConfig, MarketingEventDispatcher,
    MarketingWebhookConfig, ProductAnalyticsClient, ProductAnalyticsConfig, SaasAnalytics,
};
use ou_ee::billing::{
    build_pg_billing_router, has_just_stopped_billing, BillingMarketingEvent, MarketingEventSink,
    PgBillingApiState, PgBillingStore, SaasBillingMarketingSink, StripeBillingProvider,
    StripeWebhookEvent,
};
use ou_ee::caller::EeAuth;
use ou_jobs::PgJobQueue;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::Sha256;
use sqlx::Row;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type StripeReplyQueue = Arc<Mutex<HashMap<String, VecDeque<(StatusCode, Value)>>>>;
type CapturedGaRequests = Arc<Mutex<Vec<(HashMap<String, String>, Value)>>>;

#[derive(Debug, Default, Clone)]
struct MockExternal {
    stripe_replies: StripeReplyQueue,
    posthog: Arc<Mutex<Vec<Value>>>,
    ga_mp: CapturedGaRequests,
}

impl MockExternal {
    fn push_stripe(&self, key: &str, status: StatusCode, body: Value) {
        self.stripe_replies
            .lock()
            .entry(key.to_string())
            .or_default()
            .push_back((status, body));
    }

    fn next_stripe(&self, key: &str) -> (StatusCode, Value) {
        self.stripe_replies
            .lock()
            .get_mut(key)
            .and_then(VecDeque::pop_front)
            .unwrap_or((StatusCode::OK, json!({ "data": [], "has_more": false })))
    }
}

async fn spawn_mock_external() -> Result<(String, MockExternal), Box<dyn std::error::Error>> {
    let state = MockExternal::default();
    let app = Router::new()
        .route(
            "/invoices",
            get(
                |State(s): State<MockExternal>, Query(q): Query<HashMap<String, String>>| async move {
                    let key = match q.get("starting_after") {
                        Some(cursor) => format!("/invoices?starting_after={cursor}"),
                        None => "/invoices".to_string(),
                    };
                    let (status, body) = s.next_stripe(&key);
                    (status, Json(body))
                },
            ),
        )
        .route(
            "/subscriptions",
            get(
                |State(s): State<MockExternal>, Query(q): Query<HashMap<String, String>>| async move {
                    let key = match q.get("starting_after") {
                        Some(cursor) => format!("/subscriptions?starting_after={cursor}"),
                        None => "/subscriptions".to_string(),
                    };
                    let (status, body) = s.next_stripe(&key);
                    (status, Json(body))
                },
            ),
        )
        .route(
            "/capture/",
            post(|State(s): State<MockExternal>, Json(body): Json<Value>| async move {
                s.posthog.lock().push(body);
                StatusCode::OK
            }),
        )
        .route(
            "/mp/collect",
            post(
                |State(s): State<MockExternal>,
                 Query(q): Query<HashMap<String, String>>,
                 Json(body): Json<Value>| async move {
                    s.ga_mp.lock().push((q, body));
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((format!("http://{addr}"), state))
}

fn test_plans() -> SubscriptionPlans {
    SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,18,3,14",
        ),
    ])
}

fn sign_stripe(secret: &str, ts: i64, body: &[u8]) -> Result<String, Box<dyn std::error::Error>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(format!("{ts}.").as_bytes());
    mac.update(body);
    let sig = hex::encode(mac.finalize().into_bytes());
    Ok(format!("t={ts},v1={sig}"))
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

#[tokio::test]
async fn stripe_marketing_pagination_and_saas_billing_marketing_sink_full_flow() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let (base_url, mock) = spawn_mock_external().await?;

    let stripe = Arc::new(
        StripeBillingProvider::new("sk_test_marketing", Some(base_url.clone()))?
            .with_retry_scale_ms(1),
    );

    // 1. Multi-page pagination on list_paid_invoices (both status_transitions.paid_at and created fallback).
    mock.push_stripe(
        "/invoices",
        StatusCode::OK,
        json!({
            "has_more": true,
            "data": [{
                "id": "in_p1",
                "amount_paid": 2200,
                "currency": "USD",
                "created": 1_700_000_000,
                "status_transitions": { "paid_at": 1_700_000_100 }
            }]
        }),
    );
    mock.push_stripe(
        "/invoices?starting_after=in_p1",
        StatusCode::OK,
        json!({
            "has_more": false,
            "data": [{
                "id": "in_p2",
                "amount_paid": 1100,
                "currency": "usd",
                "created": 1_699_000_000
            }]
        }),
    );
    let invoices = stripe.list_paid_invoices("cus_page").await?;
    assert_eq!(invoices.len(), 2);
    assert_eq!(invoices[0].id, "in_p1");
    assert_eq!(invoices[0].paid_at, 1_700_000_100);
    assert_eq!(invoices[1].id, "in_p2");
    assert_eq!(invoices[1].paid_at, 1_699_000_000);

    // 2. Multi-page pagination on was_subscription_replaced (found + not-found).
    mock.push_stripe(
        "/subscriptions",
        StatusCode::OK,
        json!({
            "has_more": true,
            "data": [{ "id": "sub_old", "metadata": {} }]
        }),
    );
    mock.push_stripe(
        "/subscriptions?starting_after=sub_old",
        StatusCode::OK,
        json!({
            "has_more": false,
            "data": [{ "id": "sub_new", "metadata": { "replacedSubscriptionId": "sub_old" } }]
        }),
    );
    assert!(
        stripe
            .was_subscription_replaced("cus_page", "sub_old")
            .await?
    );

    mock.push_stripe(
        "/subscriptions",
        StatusCode::OK,
        json!({
            "has_more": false,
            "data": [{ "id": "sub_only", "metadata": {} }]
        }),
    );
    assert!(
        !stripe
            .was_subscription_replaced("cus_page", "sub_only")
            .await?
    );

    // 3. has_just_stopped_billing transitions.
    assert!(has_just_stopped_billing(&StripeWebhookEvent {
        id: "e1".into(),
        event_type: "customer.subscription.updated".into(),
        data: json!({
            "object": { "id": "s1", "status": "unpaid" },
            "previous_attributes": { "status": "active" }
        }),
    }));
    assert!(!has_just_stopped_billing(&StripeWebhookEvent {
        id: "e2".into(),
        event_type: "customer.subscription.updated".into(),
        data: json!({
            "object": { "id": "s1", "status": "unpaid" },
            "previous_attributes": { "status": "unpaid" }
        }),
    }));
    assert!(!has_just_stopped_billing(&StripeWebhookEvent {
        id: "e3".into(),
        event_type: "customer.subscription.updated".into(),
        data: json!({
            "object": { "id": "s1", "status": "canceled" },
            "previous_attributes": { "status": "active" }
        }),
    }));

    // 4. Seed live User + Project for signed webhook + SaasBillingMarketingSink tests.
    let user_id = Uuid::new_v4();
    let project_id = Uuid::new_v4();
    let trial_end = Utc::now() - ChronoDuration::minutes(10);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           VALUES ($1, 1, 'buyer@ee-saas.test', 'buyer')"#,
    )
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "createdByUserId", "createdOwnerEmail",
               "paymentProviderCustomerId", "paymentProviderSubscriptionId",
               "paymentProviderPlanId", "planName", "trialEndsAt",
               "utmSource", "utmMedium", "utmCampaign", "clickIds"
           ) VALUES (
               $1, 1, 'EE SaaS', 'ee-saas',
               $2, 'buyer@ee-saas.test',
               'cus_ee_live', 'sub_ee_live',
               'price_growth_m', 'Growth', $3,
               'google', 'cpc', 'cloud-launch', '{"gclid":"g1"}'::jsonb
           )"#,
    )
    .bind(project_id)
    .bind(user_id)
    .bind(trial_end)
    .execute(&pool)
    .await?;

    let analytics = Arc::new(SaasAnalytics {
        product_analytics: ProductAnalyticsClient::new(ProductAnalyticsConfig {
            api_key: Some("phc_ee_key".to_string()),
            host: Some(base_url.clone()),
        }),
        marketing: MarketingEventDispatcher::new(MarketingWebhookConfig {
            webhook_url: Some("https://marketing.example.test/hook".to_string()),
            webhook_secret: Some("whsec_ee_marketing".to_string()),
        }),
        google_analytics: GoogleAnalyticsMpClient::new(GoogleAnalyticsMpConfig {
            google_tag_manager_enabled: true,
            api_secret: Some("ga_ee_secret".to_string()),
            endpoint_url: format!("{base_url}/mp/collect"),
            measurement_id: "G-76XZF1WF3Z".to_string(),
        }),
        billing_enabled: true,
        is_enterprise_edition: true,
    });

    let sink = Arc::new(SaasBillingMarketingSink::new(
        pool.clone(),
        test_plans(),
        Some(Arc::clone(&stripe)),
        Arc::clone(&analytics),
    ));
    assert!(format!("{sink:?}").contains("SaasBillingMarketingSink"));
    sink.record(BillingMarketingEvent::InvoicePaid {
        project_id: Some(project_id),
        invoice_id: "in_direct".into(),
        customer_id: "cus_ee_live".into(),
        amount: 22.0,
        currency: "usd".into(),
    })
    .await;

    // Edge cases: missing fields, $0 invoice, Stripe API errors, unhandled event, stripe=None.
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_missing".into(),
            event_type: "invoice.paid".into(),
            data: json!({ "object": { "amount_paid": 2200 } }),
        },
        None,
        None,
    )
    .await;
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_zero".into(),
            event_type: "invoice.paid".into(),
            data: json!({ "object": { "id": "in_0", "customer": "cus_ee_live", "amount_paid": 0 } }),
        },
        None,
        None,
    )
    .await;
    mock.push_stripe(
        "/invoices",
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": { "message": "stripe down" } }),
    );
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_inv_err".into(),
            event_type: "invoice.paid".into(),
            data: json!({ "object": { "id": "in_err", "customer": "cus_ee_live", "amount_paid": 2200 } }),
        },
        None,
        None,
    )
    .await;
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_sub_missing".into(),
            event_type: "customer.subscription.deleted".into(),
            data: json!({ "object": { "status": "canceled" } }),
        },
        None,
        None,
    )
    .await;
    mock.push_stripe(
        "/subscriptions",
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": { "message": "subs error" } }),
    );
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_sub_err1".into(),
            event_type: "customer.subscription.deleted".into(),
            data: json!({ "object": { "id": "sub_ee_live", "customer": "cus_ee_live", "status": "canceled" } }),
        },
        None,
        None,
    )
    .await;
    mock.push_stripe(
        "/subscriptions",
        StatusCode::OK,
        json!({ "has_more": false, "data": [] }),
    );
    mock.push_stripe(
        "/invoices",
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": { "message": "inv error" } }),
    );
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_sub_err2".into(),
            event_type: "customer.subscription.deleted".into(),
            data: json!({ "object": { "id": "sub_ee_live", "customer": "cus_ee_live", "status": "canceled" } }),
        },
        None,
        None,
    )
    .await;
    sink.report_stripe_webhook(
        &StripeWebhookEvent {
            id: "e_other".into(),
            event_type: "charge.succeeded".into(),
            data: json!({ "object": {} }),
        },
        None,
        None,
    )
    .await;

    // stripe=None paths for both invoice.paid and subscription.deleted / subscription.updated.
    let sink_no_stripe =
        SaasBillingMarketingSink::new(pool.clone(), test_plans(), None, Arc::clone(&analytics));
    sink_no_stripe
        .report_stripe_webhook(
            &StripeWebhookEvent {
                id: "e_nostripe_inv".into(),
                event_type: "invoice.paid".into(),
                data: json!({ "object": { "id": "in_ns", "customer": "cus_unknown", "amount_paid": 2200 } }),
            },
            Some(Utc::now().timestamp()),
            None,
        )
        .await;
    sink_no_stripe
        .report_stripe_webhook(
            &StripeWebhookEvent {
                id: "e_nostripe_sub_upd".into(),
                event_type: "customer.subscription.updated".into(),
                data: json!({
                    "object": {
                        "id": "sub_ns_upd",
                        "customer": { "id": "cus_unknown" },
                        "status": "unpaid",
                        "items": { "data": [{ "price": { "id": "price_growth_m" } }] }
                    },
                    "previous_attributes": { "status": "active" }
                }),
            },
            Some(Utc::now().timestamp()),
            None,
        )
        .await;

    // 5. Full signed Stripe webhook route -> invoice.paid (trial conversion -> PostHog + MarketingEvent + GA4 MP)
    //    AND customer.subscription.deleted -> PostHog + MarketingEvent!
    let webhook_secret = "whsec_ee_test_live";
    let api_state = Arc::new(
        PgBillingApiState::new(
            true,
            webhook_secret.to_string(),
            None,
            Arc::new(PgBillingStore::new(pool.clone())),
        )
        .with_plans(test_plans())
        .with_marketing_events(Arc::clone(&sink) as Arc<dyn MarketingEventSink>),
    );
    let app = build_pg_billing_router(
        api_state,
        EeAuth::new(Arc::new(ou_base_api::InMemoryAuthResolver::new(
            "test-secret",
        ))),
    );

    let now_ts = Utc::now().timestamp();
    mock.push_stripe(
        "/invoices",
        StatusCode::OK,
        json!({
            "has_more": false,
            "data": [{
                "id": "in_live_conv",
                "amount_paid": 2200,
                "currency": "usd",
                "created": now_ts,
                "status_transitions": { "paid_at": now_ts }
            }]
        }),
    );
    let inv_payload = serde_json::to_vec(&json!({
        "id": "evt_live_inv_paid",
        "type": "invoice.paid",
        "created": now_ts,
        "data": {
            "object": {
                "id": "in_live_conv",
                "customer": "cus_ee_live",
                "amount_paid": 2200,
                "currency": "usd",
                "billing_reason": "subscription_cycle",
                "created": now_ts,
                "status_transitions": { "paid_at": now_ts }
            }
        }
    }))?;
    let sig = sign_stripe(webhook_secret, now_ts, &inv_payload)?;
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/billing/webhook")
                .header("stripe-signature", sig)
                .body(Body::from(inv_payload))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    mock.push_stripe(
        "/subscriptions",
        StatusCode::OK,
        json!({ "has_more": false, "data": [{ "id": "sub_ee_live", "metadata": {} }] }),
    );
    mock.push_stripe(
        "/invoices",
        StatusCode::OK,
        json!({
            "has_more": false,
            "data": [{
                "id": "in_live_conv",
                "amount_paid": 2200,
                "currency": "usd",
                "created": now_ts,
                "status_transitions": { "paid_at": now_ts }
            }]
        }),
    );
    let del_payload = serde_json::to_vec(&json!({
        "id": "evt_live_sub_del",
        "type": "customer.subscription.deleted",
        "created": now_ts,
        "data": {
            "object": {
                "id": "sub_ee_live",
                "customer": "cus_ee_live",
                "status": "canceled",
                "currency": "usd",
                "canceled_at": now_ts,
                "trial_end": trial_end.timestamp(),
                "cancellation_details": { "reason": "cancellation_requested" },
                "items": { "data": [{ "price": { "id": "price_growth_m" } }] }
            }
        }
    }))?;
    let del_sig = sign_stripe(webhook_secret, now_ts, &del_payload)?;
    let resp = app
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/billing/webhook")
                .header("stripe-signature", del_sig)
                .body(Body::from(del_payload))?,
        )
        .await?;
    assert_eq!(resp.status(), StatusCode::OK);

    assert!(
        wait_for(|| {
            let ph = mock.posthog.lock();
            ph.iter().any(|e| e["event"] == "server/first_payment")
                && ph.iter().any(|e| e["event"] == "server/subscription_ended")
                && !mock.ga_mp.lock().is_empty()
        })
        .await
    );

    let ga = mock.ga_mp.lock().clone();
    assert_eq!(ga.len(), 1);
    assert_eq!(
        ga[0].0.get("api_secret").map(String::as_str),
        Some("ga_ee_secret")
    );
    assert_eq!(ga[0].1["events"][1]["name"], "purchase");
    assert_eq!(
        ga[0].1["events"][1]["params"]["transaction_id"],
        format!("first_payment:{project_id}")
    );

    let job_rows = sqlx::query(
        r#"SELECT idempotency_key FROM ou_jobs WHERE queue = 'MarketingEvent' ORDER BY id ASC"#,
    )
    .fetch_all(&pool)
    .await?;
    let keys: Vec<String> = job_rows
        .iter()
        .filter_map(|r| {
            r.try_get::<Option<String>, _>("idempotency_key")
                .ok()
                .flatten()
        })
        .collect();
    assert!(keys.contains(&format!("first_payment:{project_id}")));
    assert!(keys.contains(&"subscription_ended:sub_ee_live".to_string()));

    // Free-plan and unknown customers skip Stripe invoice pagination completely.
    let free_project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "version", "name", "slug",
               "createdByUserId", "createdOwnerEmail",
               "paymentProviderCustomerId", "paymentProviderPlanId", "planName"
           ) VALUES (
               $1, 1, 'EE Free', 'ee-free',
               $2, 'buyer@ee-saas.test',
               'cus_ee_free', 'price_free_m', 'Free'
           )"#,
    )
    .bind(free_project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    mock.push_stripe(
        "/invoices",
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({ "error": { "message": "must not be called" } }),
    );
    for (event_id, customer_id) in [
        ("e_free_skip", "cus_ee_free"),
        ("e_unknown_skip", "cus_ee_unknown_skip"),
    ] {
        sink.report_stripe_webhook(
            &StripeWebhookEvent {
                id: event_id.into(),
                event_type: "invoice.paid".into(),
                data: json!({
                    "object": {
                        "id": format!("in_{event_id}"),
                        "customer": customer_id,
                        "amount_paid": 1500
                    }
                }),
            },
            Some(now_ts),
            None,
        )
        .await;
    }
    assert_eq!(
        mock.stripe_replies
            .lock()
            .get("/invoices")
            .map(VecDeque::len),
        Some(1),
        "Free-plan and unknown customers must not call Stripe /invoices"
    );

    Ok(())
}
