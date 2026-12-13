//! Behaviour of `ou_ee::billing`: Stripe webhook signatures, the Stripe HTTP
//! client against a scripted Stripe, and the billing routes.

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::{Request as AxumRequest, State};
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use ou_ee::billing::{
    build_billing_router, sign_stripe_webhook_payload, verify_stripe_webhook_signature,
    BillingApiState, BillingError, BillingProvider, BillingSubscription, InvoicePaymentResult,
    StripeBillingProvider, StripeWebhookEvent, SubscriptionItemSpec, DEFAULT_STRIPE_INVOICE_FOOTER,
    MAX_TRIAL_LENGTH_IN_DAYS, PINNED_STRIPE_VERSION, RETIRED_LICENSED_METERED_PRICE_IDS,
    STRIPE_MAX_NETWORK_RETRIES, STRIPE_READ_429_MAX_RETRIES, STRIPE_WEBHOOK_TOLERANCE_SECS,
};
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::future::IntoFuture;
use std::sync::Arc;
use tokio::net::TcpListener;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ---------------------------------------------------------------------------
// A scripted Stripe: answers each `METHOD /path` from a queue (200 `{}` once
// the queue is empty) and records every request it was sent.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Call {
    method: String,
    path: String,
    headers: HeaderMap,
    body: String,
}

impl Call {
    fn form(&self) -> Vec<(String, String)> {
        url::form_urlencoded::parse(self.body.as_bytes())
            .into_owned()
            .collect()
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }
}

#[derive(Debug, Clone)]
struct Reply {
    status: u16,
    body: String,
    retry_after: Option<&'static str>,
}

fn reply(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body: body.to_string(),
        retry_after: None,
    }
}

fn raw_reply(status: u16, body: &str) -> Reply {
    Reply {
        status,
        body: body.to_string(),
        retry_after: None,
    }
}

#[derive(Debug, Default)]
struct Script {
    replies: HashMap<String, VecDeque<Reply>>,
    calls: Vec<Call>,
}

#[derive(Debug, Clone, Default)]
struct MockStripe(Arc<Mutex<Script>>);

impl MockStripe {
    fn on(&self, route: &str, replies: Vec<Reply>) {
        self.0
            .lock()
            .replies
            .entry(route.to_string())
            .or_default()
            .extend(replies);
    }

    fn calls(&self) -> Vec<Call> {
        self.0.lock().calls.clone()
    }

    fn take_calls(&self) -> Vec<Call> {
        std::mem::take(&mut self.0.lock().calls)
    }

    async fn serve(&self) -> Result<String, std::io::Error> {
        let app = Router::new().fallback(answer).with_state(self.clone());
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{addr}/v1"))
    }
}

async fn answer(State(mock): State<MockStripe>, req: AxumRequest) -> Response {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, usize::MAX)
        .await
        .unwrap_or_default();
    let path = parts
        .uri
        .path()
        .strip_prefix("/v1")
        .unwrap_or("")
        .to_string();
    let key = format!("{} {path}", parts.method);
    let mut script = mock.0.lock();
    script.calls.push(Call {
        method: parts.method.to_string(),
        path,
        headers: parts.headers,
        body: String::from_utf8_lossy(&bytes).into_owned(),
    });
    let next = script
        .replies
        .get_mut(&key)
        .and_then(VecDeque::pop_front)
        .unwrap_or_else(|| reply(200, json!({})));
    let status = StatusCode::from_u16(next.status).unwrap_or(StatusCode::OK);
    let mut response = (status, next.body).into_response();
    if let Some(wait) = next.retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static(wait));
    }
    response
}

async fn stripe_with(
    mock: &MockStripe,
) -> Result<StripeBillingProvider, Box<dyn std::error::Error>> {
    let base = mock.serve().await?;
    Ok(StripeBillingProvider::new("sk_test_mock", Some(base))?.with_retry_scale_ms(1))
}

/// A Stripe nobody answers at: every request fails before any HTTP status.
fn unreachable_stripe() -> Result<StripeBillingProvider, BillingError> {
    Ok(
        StripeBillingProvider::new("sk_test_mock", Some("http://127.0.0.1:1/v1".to_string()))?
            .with_retry_scale_ms(1),
    )
}

fn form_value<'a>(form: &'a [(String, String)], key: &str) -> Option<&'a str> {
    form.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

// ---------------------------------------------------------------------------
// Stripe webhook signatures (stripe-node's `webhooks.constructEvent`)
// ---------------------------------------------------------------------------

#[test]
fn a_signed_payload_verifies_and_returns_its_timestamp() -> TestResult {
    let body = br#"{"id":"evt_1","type":"invoice.payment_succeeded"}"#;
    let header = sign_stripe_webhook_payload(body, "whsec_abc", 1_700_000_000)?;
    let (t, v1) = header.split_once(',').ok_or("t and v1")?;
    assert_eq!(t, "t=1700000000");
    let sig = v1.strip_prefix("v1=").ok_or("v1 prefix")?;
    assert_eq!(sig.len(), 64);
    assert!(sig.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(
        verify_stripe_webhook_signature(body, &header, "whsec_abc", 1_700_000_000)?,
        1_700_000_000
    );
    // Within the 5 minutes after the timestamp.
    assert!(verify_stripe_webhook_signature(
        body,
        &header,
        "whsec_abc",
        1_700_000_000 + STRIPE_WEBHOOK_TOLERANCE_SECS
    )
    .is_ok());
    Ok(())
}

#[test]
fn the_signature_is_stripes_hmac_over_timestamp_dot_body() -> TestResult {
    // Stripe's documented example: HMAC-SHA256("whsec_test", "12345.{}") in hex.
    let header = sign_stripe_webhook_payload(b"{}", "whsec_test", 12345)?;
    let expected = {
        use hmac::{Hmac, Mac};
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(b"whsec_test")?;
        mac.update(b"12345.{}");
        hex::encode(mac.finalize().into_bytes())
    };
    assert_eq!(header, format!("t=12345,v1={expected}"));
    Ok(())
}

#[test]
fn a_webhook_without_a_secret_timestamp_or_v1_is_refused() -> TestResult {
    let body = b"{}";
    let now = 1_700_000_000;
    let header = sign_stripe_webhook_payload(body, "whsec_abc", now)?;
    for secret in ["", "   "] {
        assert_eq!(
            verify_stripe_webhook_signature(body, &header, secret, now),
            Err(BillingError::InvalidWebhookSignature(
                "webhook secret is not configured".to_string()
            ))
        );
    }
    let sig = header.split_once(",v1=").ok_or("v1")?.1;
    let missing_timestamp =
        BillingError::InvalidWebhookSignature("missing timestamp in stripe-signature".to_string());
    assert_eq!(
        verify_stripe_webhook_signature(body, &format!("v1={sig}"), "whsec_abc", now),
        Err(missing_timestamp.clone())
    );
    // A timestamp that is not a number is no timestamp.
    assert_eq!(
        verify_stripe_webhook_signature(body, &format!("t=soon,v1={sig}"), "whsec_abc", now),
        Err(missing_timestamp)
    );
    let missing_v1 = BillingError::InvalidWebhookSignature(
        "missing v1 signature in stripe-signature".to_string(),
    );
    assert_eq!(
        verify_stripe_webhook_signature(body, &format!("t={now}"), "whsec_abc", now),
        Err(missing_v1.clone())
    );
    // An empty v1 and the v0 scheme are no v1 signature either.
    assert_eq!(
        verify_stripe_webhook_signature(body, &format!("t={now},v1=,v0={sig}"), "whsec_abc", now),
        Err(missing_v1)
    );
    Ok(())
}

#[test]
fn any_one_matching_v1_signature_among_several_is_enough() -> TestResult {
    let body = br#"{"id":"evt_2"}"#;
    let now = 1_700_000_100;
    let header = sign_stripe_webhook_payload(body, "whsec_new", now)?;
    let good = header.split_once(",v1=").ok_or("v1")?.1;
    // Stripe sends one v1 per active secret while a secret is rolled; noise
    // without "=" and unknown schemes are skipped.
    let rolled = format!(
        " t = {now} , junk, v1=not-hex, v1={}, v1={good}, v0=abc",
        "0".repeat(64)
    );
    assert_eq!(
        verify_stripe_webhook_signature(body, &rolled, "whsec_new", now)?,
        now
    );
    // A short hex digest is compared, and refused, without panicking.
    let short = format!("t={now},v1=abcd");
    let no_match = Err(BillingError::InvalidWebhookSignature(
        "no matching v1 signature".to_string(),
    ));
    assert_eq!(
        verify_stripe_webhook_signature(body, &short, "whsec_new", now),
        no_match
    );
    // Another secret's signature, or another body, does not match.
    assert_eq!(
        verify_stripe_webhook_signature(body, &header, "whsec_old", now),
        no_match
    );
    assert_eq!(
        verify_stripe_webhook_signature(b"{\"id\":\"evt_3\"}", &header, "whsec_new", now),
        no_match
    );
    Ok(())
}

#[test]
fn a_webhook_older_than_five_minutes_is_refused() -> TestResult {
    let body = b"{}";
    let signed_at = 1_700_000_000;
    let header = sign_stripe_webhook_payload(body, "whsec_abc", signed_at)?;
    assert_eq!(
        verify_stripe_webhook_signature(
            body,
            &header,
            "whsec_abc",
            signed_at + STRIPE_WEBHOOK_TOLERANCE_SECS + 1
        ),
        Err(BillingError::InvalidWebhookSignature(
            "webhook timestamp outside 5-minute tolerance".to_string()
        ))
    );
    Ok(())
}

#[test]
fn a_webhook_dated_ahead_of_our_clock_is_accepted_as_stripe_node_does() -> TestResult {
    // stripe-node (`webhooks.constructEvent`, which Node's billing calls)
    // refuses only a timestamp older than the tolerance: Stripe's clock
    // running ahead of this server's does not lose its webhooks.
    let body = b"{}";
    let signed_at = 1_700_000_000;
    let header = sign_stripe_webhook_payload(body, "whsec_abc", signed_at)?;
    assert_eq!(
        verify_stripe_webhook_signature(body, &header, "whsec_abc", signed_at - 3_600)?,
        signed_at
    );
    // The most negative timestamp is the oldest there is, not an overflow.
    let ancient = format!("t={},v1={}", i64::MIN, "0".repeat(64));
    assert_eq!(
        verify_stripe_webhook_signature(body, &ancient, "whsec_abc", signed_at),
        Err(BillingError::InvalidWebhookSignature(
            "webhook timestamp outside 5-minute tolerance".to_string()
        ))
    );
    Ok(())
}

#[test]
fn billing_errors_say_what_failed() {
    assert_eq!(BillingError::Disabled.to_string(), "billing is disabled");
    assert_eq!(
        BillingError::InvalidInput("x".to_string()).to_string(),
        "invalid billing input: x"
    );
    assert_eq!(
        BillingError::StripeApi {
            status: 402,
            message: "card declined".to_string()
        }
        .to_string(),
        "stripe api error (status 402): card declined"
    );
}

#[test]
fn a_requires_action_error_never_prints_the_client_secret() {
    // The PaymentIntent's client secret completes the payment: it is handed
    // to the cardholder's browser, never written where errors are logged.
    let err = BillingError::RequiresAction {
        payment_intent_client_secret: Some(CLIENT_SECRET.to_string()),
    };
    assert_eq!(err.to_string(), "invoice requires customer authentication");
    // Nor when the error itself is printed, as `{:?}` in a log line or a
    // failed assertion prints it.
    assert_eq!(
        format!("{err:?}"),
        "RequiresAction { has_payment_intent_client_secret: true, .. }"
    );
    assert_eq!(
        format!(
            "{:?}",
            BillingError::RequiresAction {
                payment_intent_client_secret: None
            }
        ),
        "RequiresAction { has_payment_intent_client_secret: false, .. }"
    );
    // The other errors print as they read.
    assert_eq!(format!("{:?}", BillingError::Disabled), "Disabled");
    assert_eq!(
        format!("{:?}", BillingError::InvalidInput("x".to_string())),
        r#"InvalidInput("x")"#
    );
    assert_eq!(
        format!(
            "{:?}",
            BillingError::InvalidWebhookSignature("y".to_string())
        ),
        r#"InvalidWebhookSignature("y")"#
    );
    assert_eq!(
        format!(
            "{:?}",
            BillingError::StripeApi {
                status: 402,
                message: "Your card was declined.".to_string()
            }
        ),
        r#"StripeApi { status: 402, message: "Your card was declined." }"#
    );
}

/// A PaymentIntent's client secret, as a Stripe refusal can carry it.
const CLIENT_SECRET: &str = "never-print-this-client-secret-5f1a";

#[tokio::test]
async fn a_stripe_refusal_keeps_what_stripe_said_and_never_its_whole_answer() -> TestResult {
    // A declined invoice payment answers with the PaymentIntent, client
    // secret included. The error keeps only Stripe's sentence, as
    // stripe-node's StripeError does.
    let mock = MockStripe::default();
    let declined = json!({"error": {
        "code": "card_declined",
        "message": "Your card was declined.",
        "payment_intent": {"id": "pi_1", "client_secret": CLIENT_SECRET},
    }});
    mock.on(
        "POST /subscriptions",
        vec![
            reply(402, declined),
            reply(400, json!({"error": {"code": "x"}})),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    let err = match stripe.subscribe_to_plan("cus_x", "price_p", 3, None).await {
        Err(err) => err,
        Ok(other) => return Err(format!("expected a refusal, got {other:?}").into()),
    };
    assert_eq!(
        err,
        BillingError::StripeApi {
            status: 402,
            message: "Your card was declined.".to_string()
        }
    );
    assert!(!err.to_string().contains(CLIENT_SECRET));
    assert!(!format!("{err:?}").contains(CLIENT_SECRET));
    // A refusal that gives no sentence says so.
    assert_eq!(
        stripe.subscribe_to_plan("cus_x", "price_p", 3, None).await,
        Err(BillingError::StripeApi {
            status: 400,
            message: "Stripe gave no reason".to_string()
        })
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// The Stripe client against a scripted Stripe
// ---------------------------------------------------------------------------

#[test]
fn the_stripe_client_never_prints_its_secret_key() -> TestResult {
    let stripe = StripeBillingProvider::new("sk_live_never_printed", None)?;
    let printed = format!("{stripe:?}");
    assert!(!printed.contains("sk_live_never_printed"), "{printed}");
    // What it does print: where it calls, by default Stripe's own API.
    assert!(printed.contains("https://api.stripe.com/v1"), "{printed}");
    Ok(())
}

#[tokio::test]
async fn every_stripe_call_is_authenticated_and_pinned_to_the_api_version() -> TestResult {
    let mock = MockStripe::default();
    mock.on("POST /customers", vec![reply(200, json!({"id": "cus_9"}))]);
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.create_customer("ops@acme.com", "Acme").await?,
        "cus_9"
    );
    let calls = mock.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].method, "POST");
    assert_eq!(
        calls[0].header("authorization"),
        Some("Bearer sk_test_mock")
    );
    assert_eq!(
        calls[0].header("stripe-version"),
        Some(PINNED_STRIPE_VERSION)
    );
    assert_eq!(calls[0].header("idempotency-key"), None);
    let form = calls[0].form();
    assert_eq!(form_value(&form, "email"), Some("ops@acme.com"));
    assert_eq!(form_value(&form, "name"), Some("Acme"));
    // Every invoice says how telemetry is billed, in Node's words
    // (DEFAULT_STRIPE_INVOICE_FOOTER in ee/Server/Billing/StripeBillingProvider.ts).
    assert_eq!(
        form_value(&form, "invoice_settings[footer]"),
        Some(
            "Telemetry ingest is billed in $0.01 units based on GB ingested and retention days \
             (pro-rated from $0.10/GB for 15-day retention, 7-day minimum). View daily usage by \
             service or host and set daily ingestion caps in Project Settings > Telemetry & APM \
             > Usage."
        )
    );
    assert_eq!(
        form_value(&form, "invoice_settings[footer]"),
        Some(DEFAULT_STRIPE_INVOICE_FOOTER)
    );
    Ok(())
}

#[tokio::test]
async fn a_customer_stripe_returns_without_an_id_is_an_error() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /customers",
        vec![reply(200, json!({"object": "customer"}))],
    );
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.create_customer("a@b.co", "B").await,
        Err(BillingError::StripeApi {
            status: 200,
            message: "Stripe createCustomer missing id".to_string()
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_5xx_is_retried_with_backoff_until_it_succeeds() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /customers",
        vec![
            raw_reply(500, "boom"),
            raw_reply(503, "busy"),
            reply(200, json!({"id": "cus_after_retries"})),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.create_customer("a@b.co", "B").await?,
        "cus_after_retries"
    );
    assert_eq!(mock.calls().len(), 1 + STRIPE_MAX_NETWORK_RETRIES);
    Ok(())
}

#[tokio::test]
async fn a_5xx_on_every_attempt_returns_the_last_answer() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /subscriptions",
        vec![
            raw_reply(500, "first"),
            raw_reply(502, "second"),
            raw_reply(503, "third"),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.subscribe_to_metered_plan("cus_1", "price_m").await,
        Err(BillingError::StripeApi {
            status: 503,
            message: "Invalid JSON received from the Stripe API".to_string()
        })
    );
    assert_eq!(mock.calls().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_4xx_is_final_and_never_retried() -> TestResult {
    let mock = MockStripe::default();
    let refusal = json!({"error": {"code": "resource_missing", "message": "No such customer"}});
    mock.on("POST /subscriptions", vec![reply(400, refusal.clone())]);
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.subscribe_to_plan("cus_x", "price_p", 3, None).await,
        Err(BillingError::StripeApi {
            status: 400,
            message: "No such customer".to_string()
        })
    );
    assert_eq!(mock.calls().len(), 1);
    // Not even a refusal Stripe words as plain text.
    mock.on("POST /subscriptions", vec![raw_reply(402, "declined")]);
    assert!(matches!(
        stripe.subscribe_to_plan("cus_x", "price_p", 3, None).await,
        Err(BillingError::StripeApi { status: 402, .. })
    ));
    assert_eq!(mock.calls().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_success_whose_body_is_not_json_is_an_error() -> TestResult {
    let mock = MockStripe::default();
    mock.on("POST /customers", vec![raw_reply(200, "<html>")]);
    let stripe = stripe_with(&mock).await?;
    match stripe.create_customer("a@b.co", "B").await {
        Err(BillingError::StripeApi { status, message }) => {
            assert_eq!(status, 200);
            assert!(message.starts_with("invalid JSON: "), "{message}");
        }
        other => return Err(format!("expected invalid JSON, got {other:?}").into()),
    }
    Ok(())
}

#[tokio::test]
async fn an_unreachable_stripe_is_retried_then_reported_as_status_0() -> TestResult {
    let stripe = unreachable_stripe()?;
    for result in [
        stripe.create_customer("a@b.co", "B").await.map(|_| ()),
        stripe.get_customer_balance("cus_1").await.map(|_| ()),
        stripe.cancel_subscription("sub_1").await,
    ] {
        assert!(
            matches!(result, Err(BillingError::StripeApi { status: 0, .. })),
            "{result:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn subscribing_sends_at_least_one_seat_and_caps_the_trial() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /subscriptions",
        vec![
            reply(
                200,
                json!({
                    "id": "sub_1",
                    "customer": "cus_1",
                    "status": "trialing",
                    "trial_end": 1_800_000_000,
                    "items": {"data": [
                        {"id": "si_1", "price": {"id": "price_growth"}, "quantity": 1},
                        {"id": "si_2", "price": {"id": "price_metered"}}
                    ]}
                }),
            ),
            reply(200, json!({})),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    let sub = stripe
        .subscribe_to_plan("cus_1", "price_growth", 0, Some(9_999))
        .await?;
    assert_eq!(
        sub,
        BillingSubscription {
            id: "sub_1".to_string(),
            customer_id: "cus_1".to_string(),
            status: "trialing".to_string(),
            items: vec![
                SubscriptionItemSpec {
                    item_id: "si_1".to_string(),
                    price_id: "price_growth".to_string(),
                    quantity: Some(1),
                },
                SubscriptionItemSpec {
                    item_id: "si_2".to_string(),
                    price_id: "price_metered".to_string(),
                    quantity: None,
                },
            ],
            trial_end: Some(1_800_000_000),
        }
    );
    // An answer missing its fields falls back: the customer asked for,
    // "active", no items, no trial.
    let bare = stripe
        .subscribe_to_plan("cus_2", "price_growth", 4, None)
        .await?;
    assert_eq!(
        bare,
        BillingSubscription {
            id: String::new(),
            customer_id: "cus_2".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
        }
    );
    let calls = mock.calls();
    let first = calls[0].form();
    assert_eq!(form_value(&first, "customer"), Some("cus_1"));
    assert_eq!(form_value(&first, "items[0][price]"), Some("price_growth"));
    assert_eq!(form_value(&first, "items[0][quantity]"), Some("1"));
    assert_eq!(
        form_value(&first, "trial_period_days"),
        Some(MAX_TRIAL_LENGTH_IN_DAYS.to_string().as_str())
    );
    let second = calls[1].form();
    assert_eq!(form_value(&second, "items[0][quantity]"), Some("4"));
    assert_eq!(form_value(&second, "trial_period_days"), None);
    Ok(())
}

#[tokio::test]
async fn a_metered_plan_is_subscribed_without_a_quantity() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /subscriptions",
        vec![reply(200, json!({"id": "sub_m"}))],
    );
    let stripe = stripe_with(&mock).await?;
    let sub = stripe.subscribe_to_metered_plan("cus_1", "price_m").await?;
    assert_eq!(sub.id, "sub_m");
    assert_eq!(sub.customer_id, "cus_1");
    let form = mock.calls()[0].form();
    assert_eq!(
        form,
        vec![
            ("customer".to_string(), "cus_1".to_string()),
            ("items[0][price]".to_string(), "price_m".to_string()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_change_swaps_the_first_plan_item_only() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /subscriptions/sub_1",
        vec![reply(200, json!({"id": "sub_1", "status": "active"}))],
    );
    let stripe = stripe_with(&mock).await?;
    let items = vec![
        SubscriptionItemSpec {
            item_id: "si_plan".to_string(),
            price_id: "price_growth".to_string(),
            quantity: Some(5),
        },
        SubscriptionItemSpec {
            item_id: "si_addon".to_string(),
            price_id: "price_addon".to_string(),
            quantity: Some(1),
        },
    ];
    let sub = stripe.change_plan("sub_1", &items, "price_scale").await?;
    assert_eq!(sub.id, "sub_1");
    // The answer names no customer, and a plan change knows none either.
    assert_eq!(sub.customer_id, "");
    assert_eq!(
        mock.calls()[0].form(),
        vec![
            ("items[0][id]".to_string(), "si_plan".to_string()),
            ("items[0][price]".to_string(), "price_scale".to_string()),
        ]
    );
    // With no item at all, the new price is added.
    let _ = stripe.change_plan("sub_1", &[], "price_scale").await?;
    assert_eq!(
        mock.calls()[1].form(),
        vec![("items[0][price]".to_string(), "price_scale".to_string())]
    );
    Ok(())
}

#[test]
fn the_retired_licensed_prices_are_nodes_profiles_ingest_prices() {
    // RETIRED_LICENSED_METERED_PRICE_IDS in ee/Server/Billing/StripeBillingProvider.ts:
    // the live and test flat-rate Profiles Ingest prices.
    assert_eq!(
        RETIRED_LICENSED_METERED_PRICE_IDS,
        &[
            "price_1TGwTDANuQdJ93r7s0jKRxaT",
            "price_1TGwUpANuQdJ93r7b9qxa5Se"
        ]
    );
}

fn item(item_id: &str, price_id: &str) -> SubscriptionItemSpec {
    SubscriptionItemSpec {
        item_id: item_id.to_string(),
        price_id: price_id.to_string(),
        quantity: None,
    }
}

fn pairs(fields: &[(&str, &str)]) -> Vec<(String, String)> {
    fields
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[tokio::test]
async fn a_plan_change_gives_every_item_an_index_of_its_own() -> TestResult {
    let mock = MockStripe::default();
    let stripe = stripe_with(&mock).await?;
    let [retired_a, retired_b] = [
        RETIRED_LICENSED_METERED_PRICE_IDS[0],
        RETIRED_LICENSED_METERED_PRICE_IDS[1],
    ];

    // Retired items around the plan item: each keeps its index, and the
    // update asks once for no proration.
    let mixed = [
        item("si_r0", retired_a),
        item("si_plan", "price_growth"),
        item("si_r1", retired_b),
    ];
    let _ = stripe.change_plan("sub_1", &mixed, "price_scale").await?;
    assert_eq!(
        mock.take_calls()[0].form(),
        pairs(&[
            ("items[0][id]", "si_r0"),
            ("items[0][deleted]", "true"),
            ("items[1][id]", "si_plan"),
            ("items[1][price]", "price_scale"),
            ("items[2][id]", "si_r1"),
            ("items[2][deleted]", "true"),
            ("proration_behavior", "none"),
        ])
    );

    // Only retired items: the new price is a new item after them, not a
    // price set on an item being deleted.
    let only_retired = [item("si_r0", retired_a), item("si_r1", retired_b)];
    let _ = stripe
        .change_plan("sub_1", &only_retired, "price_scale")
        .await?;
    assert_eq!(
        mock.take_calls()[0].form(),
        pairs(&[
            ("items[0][id]", "si_r0"),
            ("items[0][deleted]", "true"),
            ("items[1][id]", "si_r1"),
            ("items[1][deleted]", "true"),
            ("items[2][price]", "price_scale"),
            ("proration_behavior", "none"),
        ])
    );

    // A fourth item is items[3], whatever field it carries.
    let long = [
        item("si_r0", retired_a),
        item("si_r1", retired_b),
        item("si_r2", retired_a),
        item("si_plan", "price_growth"),
    ];
    let _ = stripe.change_plan("sub_1", &long, "price_scale").await?;
    let form = mock.take_calls()[0].form();
    assert_eq!(form_value(&form, "items[2][deleted]"), Some("true"));
    assert_eq!(form_value(&form, "items[3][id]"), Some("si_plan"));
    assert_eq!(form_value(&form, "items[3][price]"), Some("price_scale"));
    Ok(())
}

#[tokio::test]
async fn a_quantity_change_touches_only_the_plans_own_item() -> TestResult {
    let mock = MockStripe::default();
    let stripe = stripe_with(&mock).await?;
    let items = vec![
        SubscriptionItemSpec {
            item_id: "si_deal".to_string(),
            price_id: "price_negotiated".to_string(),
            quantity: Some(50),
        },
        SubscriptionItemSpec {
            item_id: "si_plan".to_string(),
            price_id: "price_growth".to_string(),
            quantity: Some(5),
        },
    ];
    // No item on the plan's price: nothing is sent.
    assert!(
        !stripe
            .change_quantity("sub_1", &items, "price_scale", 9)
            .await?
    );
    assert!(mock.calls().is_empty());
    assert!(
        stripe
            .change_quantity("sub_1", &items, "price_growth", 0)
            .await?
    );
    let calls = mock.calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].path, "/subscriptions/sub_1");
    assert_eq!(
        calls[0].form(),
        vec![
            ("items[0][id]".to_string(), "si_plan".to_string()),
            ("items[0][quantity]".to_string(), "1".to_string()),
        ]
    );
    // A refusal is the caller's error.
    mock.on("POST /subscriptions/sub_1", vec![raw_reply(400, "no")]);
    assert!(stripe
        .change_quantity("sub_1", &items, "price_growth", 3)
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn metered_usage_is_set_under_the_reports_idempotency_key() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /subscription_items/si_7/usage_records",
        vec![
            raw_reply(500, "retry me"),
            reply(200, json!({"id": "mbur_1"})),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    stripe
        .add_or_update_metered_pricing("si_7", 42, "report-1")
        .await?;
    let calls = mock.calls();
    // A retry is the same request again, under the same key.
    assert_eq!(calls.len(), 2);
    for call in &calls {
        assert_eq!(call.header("idempotency-key"), Some("report-1"));
        assert_eq!(
            call.form(),
            vec![
                ("quantity".to_string(), "42".to_string()),
                ("action".to_string(), "set".to_string()),
            ]
        );
    }
    // Without a report id nothing is sent.
    assert_eq!(
        stripe.add_or_update_metered_pricing("si_7", 1, "  ").await,
        Err(BillingError::InvalidInput(
            "billing_report_id is required as idempotency key".to_string()
        ))
    );
    assert_eq!(mock.calls().len(), 2);
    mock.on(
        "POST /subscription_items/si_7/usage_records",
        vec![raw_reply(404, "gone")],
    );
    assert!(stripe
        .add_or_update_metered_pricing("si_7", 1, "report-2")
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn paying_an_invoice_maps_customer_authentication_to_requires_action() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "POST /invoices/in_1/pay",
        vec![
            reply(200, json!({"id": "in_1", "status": "paid"})),
            reply(200, json!({})),
            reply(
                402,
                json!({"error": {
                    "code": "invoice_payment_intent_requires_action",
                    "payment_intent": {"client_secret": "pi_1_secret_x"}
                }}),
            ),
            reply(402, json!({"error": {"code": "authentication_required"}})),
            reply(402, json!({"error": {"code": "card_declined"}})),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.pay_invoice("in_1").await?,
        InvoicePaymentResult {
            invoice_id: "in_1".to_string(),
            status: "paid".to_string()
        }
    );
    // Stripe's answer without the fields: the invoice asked for, "paid".
    assert_eq!(
        stripe.pay_invoice("in_1").await?,
        InvoicePaymentResult {
            invoice_id: "in_1".to_string(),
            status: "paid".to_string()
        }
    );
    assert_eq!(
        stripe.pay_invoice("in_1").await,
        Err(BillingError::RequiresAction {
            payment_intent_client_secret: Some("pi_1_secret_x".to_string())
        })
    );
    assert_eq!(
        stripe.pay_invoice("in_1").await,
        Err(BillingError::RequiresAction {
            payment_intent_client_secret: None
        })
    );
    assert!(matches!(
        stripe.pay_invoice("in_1").await,
        Err(BillingError::StripeApi { status: 402, .. })
    ));
    // Authentication refusals are answered at once, never retried.
    assert_eq!(mock.calls().len(), 5);
    Ok(())
}

#[tokio::test]
async fn a_trial_extension_is_capped_at_730_days() -> TestResult {
    let mock = MockStripe::default();
    let stripe = stripe_with(&mock).await?;
    let now = 1_700_000_000;
    let end = stripe.extend_trial("sub_1", 14, now).await?;
    assert_eq!(end, now + 14 * 86_400);
    let capped = stripe.extend_trial("sub_1", u32::MAX, now).await?;
    assert_eq!(capped, now + i64::from(MAX_TRIAL_LENGTH_IN_DAYS) * 86_400);
    let calls = mock.calls();
    assert_eq!(
        calls[1].form(),
        vec![("trial_end".to_string(), capped.to_string())]
    );
    mock.on("POST /subscriptions/sub_1", vec![raw_reply(400, "no")]);
    assert!(stripe.extend_trial("sub_1", 1, now).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_cancellation_is_tried_three_times_on_the_1s_3s_ladder() -> TestResult {
    let mock = MockStripe::default();
    let stripe = stripe_with(&mock).await?;
    stripe.cancel_subscription("sub_ok").await?;
    assert_eq!(mock.take_calls().len(), 1);

    mock.on(
        "DELETE /subscriptions/sub_flaky",
        vec![
            raw_reply(500, "a"),
            raw_reply(429, "b"),
            reply(200, json!({})),
        ],
    );
    stripe.cancel_subscription("sub_flaky").await?;
    let calls = mock.take_calls();
    assert_eq!(calls.len(), 3);
    assert!(calls.iter().all(|c| c.method == "DELETE"));

    mock.on(
        "DELETE /subscriptions/sub_gone",
        vec![
            raw_reply(404, "x"),
            raw_reply(404, "y"),
            raw_reply(404, "z"),
        ],
    );
    assert_eq!(
        stripe.cancel_subscription("sub_gone").await,
        Err(BillingError::StripeApi {
            status: 404,
            message: "Invalid JSON received from the Stripe API".to_string()
        })
    );
    assert_eq!(mock.take_calls().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_balance_read_waits_out_429s() -> TestResult {
    let mock = MockStripe::default();
    let mut waits: Vec<Reply> = (0..2)
        .map(|_| Reply {
            status: 429,
            body: "slow down".to_string(),
            retry_after: Some("0"),
        })
        .collect();
    // Without Retry-After the wait doubles from one unit.
    waits.push(raw_reply(429, "slow down"));
    waits.push(reply(200, json!({"id": "cus_1", "balance": -2_500})));
    mock.on("GET /customers/cus_1", waits);
    let stripe = stripe_with(&mock).await?;
    assert_eq!(stripe.get_customer_balance("cus_1").await?, -2_500);
    let calls = mock.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[0].header("authorization"),
        Some("Bearer sk_test_mock")
    );
    assert_eq!(
        calls[0].header("stripe-version"),
        Some(PINNED_STRIPE_VERSION)
    );

    // A customer without a balance has none.
    mock.on(
        "GET /customers/cus_2",
        vec![reply(200, json!({"id": "cus_2"}))],
    );
    assert_eq!(stripe.get_customer_balance("cus_2").await?, 0);
    // Stripe answers a deleted customer with a stub, which is no balance.
    mock.on(
        "GET /customers/cus_gone",
        vec![reply(200, json!({"id": "cus_gone", "deleted": true}))],
    );
    assert_eq!(
        stripe.get_customer_balance("cus_gone").await,
        Err(BillingError::InvalidInput(
            "Customer not found.".to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn a_balance_read_gives_up_after_four_429_retries() -> TestResult {
    let mock = MockStripe::default();
    let throttled: Vec<Reply> = (0..=STRIPE_READ_429_MAX_RETRIES)
        .map(|_| Reply {
            status: 429,
            body: "still throttled".to_string(),
            retry_after: Some("0"),
        })
        .collect();
    mock.on("GET /customers/cus_1", throttled);
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.get_customer_balance("cus_1").await,
        Err(BillingError::StripeApi {
            status: 429,
            message: "Invalid JSON received from the Stripe API".to_string()
        })
    );
    assert_eq!(mock.calls().len(), 1 + STRIPE_READ_429_MAX_RETRIES);
    Ok(())
}

#[tokio::test]
async fn a_balance_read_reports_refusals_and_bad_json() -> TestResult {
    let mock = MockStripe::default();
    mock.on(
        "GET /customers/cus_1",
        vec![
            reply(
                404,
                json!({"error": {"code": "resource_missing", "message": "No such customer: 'cus_1'"}}),
            ),
            raw_reply(200, "not json"),
        ],
    );
    let stripe = stripe_with(&mock).await?;
    assert_eq!(
        stripe.get_customer_balance("cus_1").await,
        Err(BillingError::StripeApi {
            status: 404,
            message: "No such customer: 'cus_1'".to_string()
        })
    );
    assert!(matches!(
        stripe.get_customer_balance("cus_1").await,
        Err(BillingError::StripeApi { status: 200, ref message }) if message.starts_with("invalid JSON")
    ));
    // Reads are not retried on anything but 429.
    assert_eq!(mock.calls().len(), 2);
    Ok(())
}

// ---------------------------------------------------------------------------
// Billing routes
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FixedBalance(Result<i64, BillingError>);

#[async_trait]
impl BillingProvider for FixedBalance {
    async fn create_customer(&self, _: &str, _: &str) -> Result<String, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn subscribe_to_plan(
        &self,
        _: &str,
        _: &str,
        _: u64,
        _: Option<u32>,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: &str,
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn change_quantity(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
        _: u64,
    ) -> Result<bool, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: u64,
        _: &str,
    ) -> Result<(), BillingError> {
        Err(BillingError::Disabled)
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::Disabled)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::Disabled)
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        self.0.clone()
    }
}

/// A project that may run pay-as-you-go work and has a Stripe customer.
const PAYG: &str = "1b4d6a9e-0f3c-4a51-9a3e-5d2c7b8e9f01";
/// A project paying by card, with no Stripe customer.
const CARD: &str = "2c5e7b0f-1a4d-4b62-8b4f-6e3d8c9f0a12";

fn billing_state(enabled: bool, balance: Result<i64, BillingError>) -> Arc<BillingApiState> {
    Arc::new(BillingApiState {
        is_billing_enabled: enabled,
        webhook_secret: "whsec_routes".to_string(),
        provider: Arc::new(FixedBalance(balance)),
        payg_allowed: RwLock::new(HashMap::from([
            (PAYG.to_string(), true),
            (CARD.to_string(), false),
        ])),
        project_customers: RwLock::new(HashMap::from([(PAYG.to_string(), "cus_payg".to_string())])),
        handled_events: RwLock::new(Vec::new()),
    })
}

/// The billing routes over `state`, and the people who call them: both projects exist.
fn billing_app(state: Arc<BillingApiState>) -> (Router, Identities) {
    let ids = Identities::new();
    ids.known_project(PAYG);
    ids.known_project(CARD);
    (build_billing_router(state, ids.auth()), ids)
}

async fn send(
    app: &Router,
    req: Request<Body>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

fn get(uri: &str, headers: &[Header]) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder().uri(uri);
    for (name, value) in headers {
        req = req.header(*name, *value);
    }
    req.body(Body::empty())
}

fn webhook(
    body: &'static [u8],
    signature: Option<&str>,
) -> Result<Request<Body>, axum::http::Error> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri("/billing/webhook");
    if let Some(sig) = signature {
        req = req.header("stripe-signature", sig);
    }
    req.body(Body::from(body))
}

#[test]
fn billing_state_debug_shows_only_whether_billing_is_on() {
    let state = billing_state(true, Ok(0));
    assert_eq!(
        format!("{state:?}"),
        "BillingApiState { is_billing_enabled: true }"
    );
}

#[tokio::test]
async fn the_webhook_route_takes_only_events_signed_with_the_secret() -> TestResult {
    let state = billing_state(true, Ok(0));
    let (app, _) = billing_app(Arc::clone(&state));
    let now = Utc::now().timestamp();

    let (status, body) = send(&app, webhook(b"{}", None)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "Missing Stripe signature header"}));
    let (status, body) = send(&app, webhook(b"", Some("t=1,v1=00"))?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "Missing raw body for webhook verification"})
    );

    let forged = sign_stripe_webhook_payload(
        br#"{"id":"evt_f","type":"invoice.payment_failed"}"#,
        "whsec_other",
        now,
    )?;
    let (status, body) = send(
        &app,
        webhook(
            br#"{"id":"evt_f","type":"invoice.payment_failed"}"#,
            Some(&forged),
        )?,
    )
    .await?;
    // stripe-node refuses both with an error that is not OneUptime's, which
    // Node answers as a failure it cannot explain.
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error": UNEXPLAINED}));

    let not_an_event: &'static [u8] = br#"{"object":"not an event"}"#;
    let sig = sign_stripe_webhook_payload(not_an_event, "whsec_routes", now)?;
    let mut request = webhook(not_an_event, Some(&sig))?;
    request
        .headers_mut()
        .insert("x-request-id", "abcdef12-3456".parse()?);
    let (status, body) = send(&app, request).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        body,
        json!({
            "error": "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: abcdef12.",
            "reference": "abcdef12",
        })
    );
    assert!(state.handled_events.read().is_empty());

    // Without a secret, nothing is checked; with billing off, nothing is done.
    let unconfigured = Arc::new(BillingApiState {
        is_billing_enabled: true,
        webhook_secret: String::new(),
        provider: Arc::new(FixedBalance(Ok(0))),
        payg_allowed: RwLock::new(HashMap::new()),
        project_customers: RwLock::new(HashMap::new()),
        handled_events: RwLock::new(Vec::new()),
    });
    let (app, _) = billing_app(unconfigured);
    let (status, body) = send(&app, webhook(b"{}", None)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "Billing webhook secret is not configured"})
    );
    let (app, _) = billing_app(billing_state(false, Ok(0)));
    let (status, body) = send(&app, webhook(b"{}", None)?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, json!({"message": "Billing is not enabled"}));
    Ok(())
}

/// Node's answer to a failure it cannot explain (`sendUnexplainedError`).
const UNEXPLAINED: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";

#[tokio::test]
async fn signed_events_are_acknowledged_and_billing_ones_recorded() -> TestResult {
    let state = billing_state(true, Ok(0));
    let (app, _) = billing_app(Arc::clone(&state));
    let now = Utc::now().timestamp();
    let events: [&'static [u8]; 7] = [
        br#"{"id":"evt_1","type":"payment_method.attached"}"#,
        br#"{"id":"evt_2","type":"payment_method.detached"}"#,
        br#"{"id":"evt_3","type":"customer.subscription.updated","data":{"object":{}}}"#,
        br#"{"id":"evt_4","type":"customer.subscription.deleted"}"#,
        br#"{"id":"evt_5","type":"invoice.payment_succeeded"}"#,
        br#"{"id":"evt_6","type":"invoice.payment_failed"}"#,
        br#"{"id":"evt_7","type":"charge.refunded"}"#,
    ];
    for event in events {
        let sig = sign_stripe_webhook_payload(event, "whsec_routes", now)?;
        let (status, body) = send(&app, webhook(event, Some(&sig))?).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"received": true}));
    }
    assert_eq!(
        *state.handled_events.read(),
        vec![
            "payment_method.attached:evt_1",
            "payment_method.detached:evt_2",
            "customer.subscription.updated:evt_3",
            "customer.subscription.deleted:evt_4",
            "invoice.payment_succeeded:evt_5",
            "invoice.payment_failed:evt_6",
        ]
    );
    let parsed: StripeWebhookEvent = serde_json::from_slice(events[2])?;
    assert_eq!(parsed.event_type, "customer.subscription.updated");
    assert_eq!(parsed.data, json!({"object": {}}));
    Ok(())
}

/// Node mounts `BillingAPI` whatever billing says: with billing off, the webhook
/// takes nothing, the gate says every project may (`canUsePayAsYouGo`), and the
/// balance route says billing is off.
#[tokio::test]
async fn with_billing_off_the_routes_answer_as_node_does() -> TestResult {
    let (app, ids) = billing_app(billing_state(false, Ok(0)));
    let (status, body) = send(&app, webhook(b"{}", Some("t=1,v1=00"))?).await?;
    assert_eq!(
        (status, body),
        (StatusCode::OK, json!({"message": "Billing is not enabled"}))
    );
    let admin = ids.master_admin()?;
    for project in [PAYG, CARD] {
        let (status, body) = send(
            &app,
            get("/billing/pay-as-you-go-status", &[admin, tenant(project)])?,
        )
        .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({"isAllowed": true})));
    }
    let (status, body) = send(
        &app,
        get("/billing/customer-balance", &[admin, tenant(PAYG)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "Billing is not enabled for this server"})
    );
    // Still only for a signed-in caller.
    let (status, _) = send(&app, get("/billing/customer-balance", &[tenant(PAYG)])?).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

/// The identity headers ou-ee once trusted are a client's words: a request that
/// carries them and nothing else is anonymous, and is refused as Node refuses it
/// (`UserMiddleware.requireUserAuthentication`).
#[tokio::test]
async fn forged_identity_headers_get_nothing_from_the_billing_routes() -> TestResult {
    let (app, ids) = billing_app(billing_state(true, Ok(1_000)));
    let forged: [Header; 4] = [
        ("x-master-admin", "true"),
        ("x-user-id", "a-user"),
        (
            "x-project-permissions",
            "ProjectOwner,ManageProjectBilling,BillingAdmin",
        ),
        ("projectid", PAYG),
    ];
    for uri in ["/billing/pay-as-you-go-status", "/billing/customer-balance"] {
        let (status, body) = send(&app, get(uri, &forged)?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(
            body,
            json!({"message": "Authentication required. Please sign in to access this resource."}),
            "{uri}"
        );
        // A signed-in outsider who forges them is an outsider still.
        let outsider = ids.user()?;
        let mut headers = vec![outsider];
        headers.extend(forged);
        let (status, body) = send(&app, get(uri, &headers)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{uri}");
        assert!(body["error"].is_string(), "{uri}: {body}");
        assert!(body.get("isAllowed").is_none() && body.get("balance").is_none());
    }
    Ok(())
}

/// A session token that cannot be used is refused as `getUserMiddleware` refuses it:
/// a `401` the browser answers by renewing its session.
#[tokio::test]
async fn a_session_token_that_cannot_be_used_is_refused_before_anything_is_read() -> TestResult {
    let (app, _) = billing_app(billing_state(true, Ok(0)));
    for uri in ["/billing/pay-as-you-go-status", "/billing/customer-balance"] {
        let (status, body) = send(
            &app,
            get(
                uri,
                &[("authorization", "Bearer not-a-session"), tenant(PAYG)],
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{uri}");
        assert_eq!(
            body,
            json!({"message": "AccessToken is invalid or expired. Please refresh your token."})
        );
    }
    Ok(())
}

#[tokio::test]
async fn pay_as_you_go_status_needs_a_signed_in_caller_and_a_project() -> TestResult {
    let (app, ids) = billing_app(billing_state(true, Ok(0)));
    let (status, _) = send(&app, get("/billing/pay-as-you-go-status", &[tenant(PAYG)])?).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let admin = ids.master_admin()?;
    let (status, body) = send(&app, get("/billing/pay-as-you-go-status", &[admin])?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "Project ID is required"}));
    for (project, allowed) in [(PAYG, true), (CARD, false)] {
        let (status, body) = send(
            &app,
            get("/billing/pay-as-you-go-status", &[admin, tenant(project)])?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, json!({"isAllowed": allowed}), "{project}");
    }
    // The master API key acts as the instance's master admin.
    let key = ids.master_api_key();
    ids.resolver().set_master_api_key(
        uuid::Uuid::parse_str(key.1)?,
        Some(uuid::Uuid::new_v4().to_string()),
    );
    let (status, body) = send(
        &app,
        get("/billing/pay-as-you-go-status", &[key, tenant(PAYG)])?,
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"isAllowed": true})));
    Ok(())
}

#[tokio::test]
async fn pay_as_you_go_status_is_only_told_to_the_projects_members() -> TestResult {
    // Node: CallerPermission.isProjectMember(req, projectId) or a master admin,
    // otherwise BadDataException("You do not have access to this project").
    let (app, ids) = billing_app(billing_state(true, Ok(0)));
    let outsiders = [ids.user()?, ids.member(CARD, &["ProjectOwner"])?];
    for outsider in outsiders {
        let (status, body) = send(
            &app,
            get("/billing/pay-as-you-go-status", &[outsider, tenant(PAYG)])?,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(
            body,
            json!({"error": "You do not have access to this project"})
        );
    }
    // Any member reads the gate, not only the billing roles: one holding nothing too.
    for held in [&[][..], &["Viewer"][..], &["BillingViewer"][..]] {
        let member = ids.member(PAYG, held)?;
        let (status, body) = send(
            &app,
            get("/billing/pay-as-you-go-status", &[member, tenant(PAYG)])?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{held:?}");
        assert_eq!(body, json!({"isAllowed": true}));
    }
    // So does the project's own API key.
    let key = ids.project_api_key(PAYG, &[])?;
    let (status, _) = send(
        &app,
        get("/billing/pay-as-you-go-status", &[key, tenant(PAYG)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn the_customer_balance_needs_billing_permission_and_a_project() -> TestResult {
    let (app, ids) = billing_app(billing_state(true, Ok(-1_250)));
    let (status, _) = send(&app, get("/billing/customer-balance", &[tenant(PAYG)])?).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, body) = send(
        &app,
        get("/billing/customer-balance", &[ids.user()?, tenant(PAYG)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "You need Project Owner, Manage Billing or a billing role to view the billing balance."})
    );
    // A master admin who names no project names nothing to look up.
    let (status, body) = send(
        &app,
        get("/billing/customer-balance", &[ids.master_admin()?])?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "findOneById.id is required"}));
    Ok(())
}

#[tokio::test]
async fn the_balance_is_read_by_owners_billing_managers_and_billing_roles() -> TestResult {
    // PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS in Common/Utils/Project/ProjectBilling.ts.
    let (app, ids) = billing_app(billing_state(true, Ok(0)));
    for held in [
        &["ProjectOwner"][..],
        &["ManageProjectBilling"][..],
        &["BillingAdmin"][..],
        &["BillingMember"][..],
        &["BillingViewer"][..],
        &["ProjectMember", "BillingViewer"][..],
    ] {
        let member = ids.member(PAYG, held)?;
        let (status, _) = send(
            &app,
            get("/billing/customer-balance", &[member, tenant(PAYG)])?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{held:?}");
    }
    // Not a project admin or member, and not a permission OneUptime has.
    for held in [
        &["ProjectAdmin"][..],
        &["ProjectMember"][..],
        &["ReadProjectBilling"][..],
        &[][..],
    ] {
        let member = ids.member(PAYG, held)?;
        let (status, _) = send(
            &app,
            get("/billing/customer-balance", &[member, tenant(PAYG)])?,
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{held:?}");
    }
    // A billing role in another project reads nothing of this one.
    let elsewhere = ids.member(CARD, &["ProjectOwner"])?;
    let (status, _) = send(
        &app,
        get("/billing/customer-balance", &[elsewhere, tenant(PAYG)])?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn the_customer_balance_is_answered_in_dollars() -> TestResult {
    // Node's getCustomerBalance answers Stripe's balance (cents) divided by 100.
    for (cents, dollars) in [(-1_250, -12.5), (4_200, 42.0), (0, 0.0)] {
        let (app, ids) = billing_app(billing_state(true, Ok(cents)));
        let (status, body) = send(
            &app,
            get(
                "/billing/customer-balance",
                &[ids.master_admin()?, tenant(PAYG)],
            )?,
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["balance"].as_f64(), Some(dollars), "{cents} cents");
    }
    Ok(())
}

#[tokio::test]
async fn a_project_without_a_stripe_customer_has_no_balance_to_read() -> TestResult {
    // Node: BadDataException("Payment Provider customer not found"), not a zero balance.
    let (app, ids) = billing_app(billing_state(true, Ok(500)));
    let (status, body) = send(
        &app,
        get(
            "/billing/customer-balance",
            &[ids.master_admin()?, tenant(CARD)],
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body,
        json!({"error": "Payment Provider customer not found"})
    );
    Ok(())
}

#[tokio::test]
async fn a_stripe_failure_reading_the_balance_is_answered_as_node_answers_it() -> TestResult {
    // A raw StripeError reaches Node's error handler: a failure it cannot
    // explain, which says nothing of what Stripe answered.
    let (app, ids) = billing_app(billing_state(
        true,
        Err(BillingError::StripeApi {
            status: 0,
            message: "connection refused".to_string(),
        }),
    ));
    let (status, body) = send(
        &app,
        get(
            "/billing/customer-balance",
            &[ids.master_admin()?, tenant(PAYG)],
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, json!({"error": UNEXPLAINED}));

    // A deleted customer is Node's BadDataException.
    let (app, ids) = billing_app(billing_state(
        true,
        Err(BillingError::InvalidInput(
            "Customer not found.".to_string(),
        )),
    ));
    let (status, body) = send(
        &app,
        get(
            "/billing/customer-balance",
            &[ids.master_admin()?, tenant(PAYG)],
        )?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body, json!({"error": "Customer not found."}));
    Ok(())
}
