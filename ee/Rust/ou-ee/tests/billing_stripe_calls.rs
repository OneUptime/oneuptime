//! The Stripe calls Node's billing services make through the contract
//! (#14237), against a scripted Stripe: each sends the requests Node's
//! `StripeBillingProvider` sends (paths, queries, forms, `Stripe-Version`,
//! idempotency keys) and gives Node's answers and errors.

#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use chrono::{DateTime, TimeDelta, Utc};
use ou_billing::{
    BeforeUsageWrite, BillingError, BillingProvider, BillingSubscription, ChangePlanRequest,
    CustomerBusinessDetails, ExtendTrialRequest, InvoiceCharge, LiveUsageAuthorization,
    MeteredPaymentCheck, MeteredPlanPrice, MeteredPlanReportOptions, MeteredSubscription,
    MeteredUsageWriteOptions, NewCustomer, PaymentMethod, ProductType, ServerMeteredPlan,
    SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlan,
    SubscriptionStatus, SubscriptionStatusEntry, SubscriptionStatusPage, Trial,
    CLIENT_SECRET_MISSING, INVOICE_NOT_GENERATED, MIN_REQUIRED_PAYMENT_METHOD_NOT_MET,
    PAYMENT_METHOD_NOT_OWNED, PROMO_CODE_INVALID, SUBSCRIPTION_ITEM_NOT_FOUND,
    UNEXPECTED_INVOICE_DISCOUNT,
};
use ou_ee::billing::{
    StripeBillingProvider, DEFAULT_STRIPE_INVOICE_FOOTER, NO_PAYMENT_METHODS_MESSAGE,
    PAYMENT_METHOD_TYPES, PAYMENT_READ_MAX_RETRIES, PINNED_STRIPE_VERSION,
    RETIRED_LICENSED_METERED_PRICE_IDS,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use stripe::{list, pairs, raw, refusal, reply, Call, MockStripe, Reply};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = concat!("sk_", "test_calls");

async fn provider(mock: &MockStripe) -> Result<StripeBillingProvider, Box<dyn std::error::Error>> {
    // The lines Node logs (a skipped seat sync, a default it could not
    // repair) are written, so what each line says is computed.
    ou_testkit::trace_everything();
    let base = mock.serve().await?;
    Ok(StripeBillingProvider::new(KEY, Some(base))?.with_retry_scale_ms(1))
}

/// What every try of a read that keeps failing for now is answered.
fn always(times: usize, answer: Reply) -> Vec<Reply> {
    (0..times).map(|_| answer.clone()).collect()
}

/// How many requests a read makes before it gives up: each try is sent
/// three times by stripe-node, and the read tries four more times.
fn read_requests() -> usize {
    3 * (1 + PAYMENT_READ_MAX_RETRIES as usize)
}

fn unreachable_read() -> BillingError {
    BillingError::ServiceUnavailable(
        "Could not reach the payment provider to read payment methods. Please try again.".into(),
    )
}

fn stripe_refused(status: u16, message: &str) -> BillingError {
    BillingError::StripeApi {
        status,
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// The transport, readPaymentProvider and writePaymentProvider
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_read_is_tried_again_as_node_tries_it_and_then_answers_503() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    // A 429 is the read's to try again, not stripe-node's.
    mock.on(
        "GET /subscriptions/sub_1",
        vec![
            refusal(429, "invalid_request_error", Some("rate_limit"), "Too many")
                .with_header("retry-after", "1"),
            reply(
                200,
                json!({"id": "sub_1", "status": "trialing", "customer": "cus_1"}),
            ),
        ],
    );
    assert_eq!(
        stripe.get_subscription_status("sub_1").await?,
        SubscriptionStatus::Trialing
    );
    let calls = mock.take_calls();
    assert_eq!(calls.len(), 2);
    for call in &calls {
        assert_eq!(call.route(), "GET /subscriptions/sub_1");
        assert_eq!(call.query, "");
        assert_eq!(
            call.header("authorization"),
            Some(concat!("Bearer sk_", "test_calls"))
        );
        assert_eq!(call.header("stripe-version"), Some(PINNED_STRIPE_VERSION));
        assert_eq!(call.header("idempotency-key"), None);
    }

    // A 5xx is sent three times by stripe-node, on each of the read's five
    // tries: then Node's 503, with Stripe's code.
    mock.on(
        "GET /subscriptions/sub_2",
        always(
            read_requests(),
            refusal(500, "api_error", Some("lock_timeout"), "boom"),
        ),
    );
    assert_eq!(
        stripe.get_subscription("sub_2").await,
        Err(BillingError::ServiceUnavailable(
            "Could not reach the payment provider to read payment methods (lock_timeout). Please try again."
                .into()
        ))
    );
    assert_eq!(mock.take_calls().len(), read_requests());

    // Stripe saying not to try again is heard by stripe-node, and a refusal
    // that is not for now is handed on as Stripe gave it.
    mock.on(
        "GET /subscriptions/sub_3",
        vec![
            refusal(500, "api_error", None, "not again")
                .with_header("stripe-should-retry", "false"),
            refusal(
                404,
                "invalid_request_error",
                Some("resource_missing"),
                "No such subscription: 'sub_3'",
            ),
        ],
    );
    assert_eq!(
        stripe.get_subscription("sub_3").await,
        Err(stripe_refused(404, "No such subscription: 'sub_3'"))
    );
    assert_eq!(mock.take_calls().len(), 2);

    // An answer that is not JSON is stripe-node's StripeAPIError, which a
    // read tries again: then the 503 without a code.
    mock.on("GET /subscriptions/sub_4", always(5, raw(200, "<html>")));
    assert_eq!(
        stripe.get_subscription("sub_4").await,
        Err(unreachable_read())
    );
    assert_eq!(mock.take_calls().len(), 5);

    // Stripe asking for another try is heard on any status.
    mock.on(
        "GET /subscriptions/sub_5",
        vec![
            refusal(400, "invalid_request_error", None, "busy")
                .with_header("stripe-should-retry", "true"),
            reply(
                200,
                json!({
                    "id": "sub_5",
                    "status": "active",
                    "customer": {"id": "cus_5"},
                    "collection_method": "send_invoice",
                    "trial_end": 1_700_000_000,
                    "items": {"data": [{"id": "si_1", "price": {"id": "price_1"}, "quantity": 3}]},
                }),
            ),
        ],
    );
    assert_eq!(
        stripe.get_subscription("sub_5").await?,
        BillingSubscription {
            id: "sub_5".into(),
            customer_id: "cus_5".into(),
            status: "active".into(),
            items: vec![SubscriptionItemSpec {
                item_id: "si_1".into(),
                price_id: "price_1".into(),
                quantity: Some(3),
            }],
            trial_end: Some(1_700_000_000),
            collection_method: Some("send_invoice".into()),
        }
    );
    assert_eq!(mock.take_calls().len(), 2);
    Ok(())
}

#[tokio::test]
async fn stripe_out_of_reach_answers_as_node_does_for_reads_writes_and_calls() -> TestResult {
    // Nothing listens on the discard port.
    let stripe = StripeBillingProvider::new(KEY, Some("http://127.0.0.1:9/v1".to_string()))?
        .with_retry_scale_ms(1);
    assert_eq!(
        stripe.get_subscription("sub_1").await,
        Err(unreachable_read())
    );
    assert_eq!(
        stripe.get_subscription_items("sub_1").await,
        Err(stripe_refused(
            0,
            "An error occurred with our connection to Stripe. Request was retried 2 times."
        ))
    );
    assert_eq!(
        stripe.set_default_payment_method("cus_1", "pm_1").await,
        Err(BillingError::ServiceUnavailable(
            "Could not reach the payment provider to update your default payment method. Please try again."
                .into()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn a_write_answers_503_for_now_and_400_with_stripes_words_otherwise() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /customers/cus_1",
        vec![
            reply(200, json!({"id": "cus_1"})),
            refusal(500, "api_error", Some("lock_timeout"), "down"),
            refusal(500, "api_error", Some("lock_timeout"), "down"),
            refusal(500, "api_error", Some("lock_timeout"), "down"),
            refusal(
                400,
                "invalid_request_error",
                None,
                " No such PaymentMethod: 'pm_x' ",
            ),
            reply(400, json!({"error": {"type": "invalid_request_error"}})),
        ],
    );
    stripe.set_default_payment_method("cus_1", "pm_1").await?;
    let calls = mock.take_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].form(),
        pairs(&[("invoice_settings[default_payment_method]", "pm_1")])
    );
    assert_eq!(
        calls[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert!(calls[0]
        .header("idempotency-key")
        .is_some_and(|key| key.starts_with("stripe-node-retry-")));

    assert_eq!(
        stripe.set_default_payment_method("cus_1", "pm_1").await,
        Err(BillingError::ServiceUnavailable(
            "Could not reach the payment provider to update your default payment method (lock_timeout). Please try again."
                .into()
        ))
    );
    // stripe-node sent the write three times, under one key.
    let tries = mock.take_calls();
    assert_eq!(tries.len(), 3);
    assert_eq!(
        tries[0].header("idempotency-key"),
        tries[2].header("idempotency-key")
    );
    assert_eq!(
        stripe.set_default_payment_method("cus_1", "pm_x").await,
        Err(BillingError::BadData(
            "No such PaymentMethod: 'pm_x'".into()
        ))
    );
    assert_eq!(
        stripe.set_default_payment_method("cus_1", "pm_x").await,
        Err(BillingError::BadData(
            "Could not update your default payment method. Please try again.".into()
        ))
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Subscriptions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_subscriptions_items_are_read_once() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /subscriptions/sub_1",
        vec![
            refusal(500, "api_error", None, "down"),
            refusal(500, "api_error", None, "down"),
            refusal(500, "api_error", None, "down"),
            reply(
                200,
                json!({"items": {"data": [
                    {"id": "si_1", "price": {"id": "price_1"}, "quantity": 2},
                    {"id": "si_2", "price": {"id": "price_m"}},
                ]}}),
            ),
        ],
    );
    // Node reads them without readPaymentProvider: stripe-node's tries only.
    assert_eq!(
        stripe.get_subscription_items("sub_1").await,
        Err(stripe_refused(500, "down"))
    );
    assert_eq!(mock.take_calls().len(), 3);
    assert_eq!(
        stripe.get_subscription_items("sub_1").await?,
        vec![
            SubscriptionItemSpec {
                item_id: "si_1".into(),
                price_id: "price_1".into(),
                quantity: Some(2),
            },
            SubscriptionItemSpec {
                item_id: "si_2".into(),
                price_id: "price_m".into(),
                quantity: None,
            },
        ]
    );
    Ok(())
}

#[tokio::test]
async fn subscriptions_are_listed_a_page_at_a_time_and_a_lost_cursor_is_said() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let missing = refusal(
        404,
        "invalid_request_error",
        Some("resource_missing"),
        "No such subscription: 'sub_gone'",
    );
    mock.on(
        "GET /subscriptions",
        vec![
            list(
                json!([{"id": "sub_9", "status": "active"}, {"id": "sub_8", "status": "past_due"}]),
                true,
            ),
            list(json!([]), false),
            missing.clone(),
            missing,
            refusal(
                400,
                "invalid_request_error",
                Some("parameter_invalid_integer"),
                "Invalid integer",
            ),
        ],
    );
    assert_eq!(
        stripe.list_subscription_statuses(None, 100).await?,
        SubscriptionStatusPage {
            subscriptions: vec![
                SubscriptionStatusEntry {
                    id: "sub_9".into(),
                    status: SubscriptionStatus::Active,
                },
                SubscriptionStatusEntry {
                    id: "sub_8".into(),
                    status: SubscriptionStatus::PastDue,
                },
            ],
            has_more: true,
        }
    );
    assert_eq!(
        stripe.list_subscription_statuses(Some("sub_8"), 2).await?,
        SubscriptionStatusPage {
            subscriptions: Vec::new(),
            has_more: false,
        }
    );
    assert_eq!(
        stripe
            .list_subscription_statuses(Some("sub_gone"), 100)
            .await,
        Err(BillingError::SubscriptionStatusCursorMissing {
            starting_after: "sub_gone".into()
        })
    );
    // Without a cursor (an empty one is none), the same refusal is Stripe's.
    assert_eq!(
        stripe.list_subscription_statuses(Some(""), 100).await,
        Err(stripe_refused(404, "No such subscription: 'sub_gone'"))
    );
    assert_eq!(
        stripe.list_subscription_statuses(Some("sub_8"), 0).await,
        Err(stripe_refused(400, "Invalid integer"))
    );
    let queries: Vec<String> = mock.calls().into_iter().map(|call| call.query).collect();
    assert_eq!(
        queries,
        [
            "status=all&limit=100",
            "status=all&limit=2&starting_after=sub_8",
            "status=all&limit=100&starting_after=sub_gone",
            "status=all&limit=100",
            "status=all&limit=0&starting_after=sub_8",
        ]
    );
    Ok(())
}

fn subscription(status: &str, items: Value, trial_end: Value) -> Reply {
    reply(
        200,
        json!({
            "id": "sub_1",
            "status": status,
            "customer": "cus_1",
            "trial_end": trial_end,
            "items": {"data": items},
        }),
    )
}

#[tokio::test]
async fn seats_go_on_the_plans_own_item_only() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let plan_item =
        |seats: u64| json!([{"id": "si_plan", "price": {"id": "price_growth"}, "quantity": seats}]);
    mock.on(
        "GET /subscriptions/sub_1",
        vec![
            subscription("canceled", plan_item(5), Value::Null),
            subscription("active", json!([]), Value::Null),
            subscription(
                "active",
                json!([
                    {"id": "si_deal", "price": {"id": "price_negotiated"}, "quantity": 50},
                    {"id": "si_m", "price": null},
                ]),
                Value::Null,
            ),
            subscription("active", plan_item(7), Value::Null),
            subscription("active", plan_item(5), Value::Null),
            subscription("active", plan_item(5), json!(4_102_444_800_i64)),
            subscription("active", plan_item(5), Value::Null),
        ],
    );
    mock.on(
        "POST /subscriptions/sub_1",
        vec![
            reply(200, json!({})),
            reply(200, json!({})),
            refusal(400, "invalid_request_error", None, "No such price"),
        ],
    );
    // Cancelled, already at 7, or a price set by hand: left as they are.
    stripe.change_quantity("sub_1", 7, "price_growth").await?;
    assert_eq!(
        stripe.change_quantity("sub_1", 7, "price_growth").await,
        Err(BillingError::BadData(SUBSCRIPTION_ITEM_NOT_FOUND.into()))
    );
    stripe.change_quantity("sub_1", 7, "price_growth").await?;
    stripe.change_quantity("sub_1", 7, "price_growth").await?;
    assert_eq!(mock.routes(), vec!["GET /subscriptions/sub_1"; 4]);
    mock.take_calls();

    // Prorated at once, but not in a trial.
    stripe.change_quantity("sub_1", 7, "price_growth").await?;
    stripe.change_quantity("sub_1", 7, "price_growth").await?;
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_1",
            "POST /subscriptions/sub_1",
            "GET /subscriptions/sub_1",
            "POST /subscriptions/sub_1",
        ]
    );
    assert_eq!(
        calls[1].form(),
        pairs(&[
            ("items[0][id]", "si_plan"),
            ("items[0][quantity]", "7"),
            ("proration_behavior", "always_invoice"),
        ])
    );
    assert_eq!(
        calls[3].form(),
        pairs(&[
            ("items[0][id]", "si_plan"),
            ("items[0][quantity]", "7"),
            ("proration_behavior", "none"),
        ])
    );
    assert_eq!(
        stripe.change_quantity("sub_1", 7, "price_growth").await,
        Err(stripe_refused(400, "No such price"))
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Metered usage
// ---------------------------------------------------------------------------

/// The pay-as-you-go check, as the usage write calls it.
#[derive(Debug, Default)]
struct Check {
    refuse: bool,
    asked: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl MeteredPaymentCheck for Check {
    async fn require_metered_subscription_payment(
        &self,
        customer_id: &str,
        live_authorization: Option<&LiveUsageAuthorization>,
    ) -> Result<(), BillingError> {
        self.asked
            .lock()
            .push((customer_id.to_string(), live_authorization.is_some()));
        if self.refuse {
            return Err(BillingError::PaymentRequired(
                "Add a payment method.".into(),
            ));
        }
        Ok(())
    }
}

/// Work before each write, counted; the `fail_on`th fails.
fn counted(count: &Arc<AtomicUsize>, fail_on: Option<usize>) -> Box<BeforeUsageWrite> {
    let count = Arc::clone(count);
    Box::new(move || {
        let count = Arc::clone(&count);
        Box::pin(async move {
            let run = count.fetch_add(1, Ordering::SeqCst) + 1;
            if Some(run) == fail_on {
                return Err(BillingError::BadData("not recorded".into()));
            }
            Ok(())
        })
    })
}

fn logs_plan() -> MeteredPlanPrice {
    MeteredPlanPrice {
        product_type: ProductType::Logs,
        price_id: Some("price_logs".into()),
    }
}

fn metered(items: Value) -> Reply {
    reply(
        200,
        json!({"id": "sub_m", "status": "active", "customer": {"id": "cus_1"}, "items": {"data": items}}),
    )
}

#[tokio::test]
async fn usage_is_charged_on_the_plans_item_after_the_payment_check() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let check = Check::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let before = counted(&runs, None);
    let plan_item = json!([{"id": "si_logs", "price": {"id": "price_logs"}}]);

    // A plan without a price charges nothing, and asks nothing.
    let unpriced = MeteredPlanPrice {
        product_type: ProductType::WatchedTables,
        price_id: None,
    };
    stripe
        .add_or_update_metered_pricing("sub_m", &unpriced, 5, MeteredUsageWriteOptions::new(&check))
        .await?;
    assert!(mock.calls().is_empty());

    mock.on(
        "GET /subscriptions/sub_m",
        vec![metered(plan_item.clone()), metered(plan_item)],
    );
    let options = MeteredUsageWriteOptions {
        before_usage_write: Some(before.as_ref()),
        idempotency_key: Some("report-1"),
        ..MeteredUsageWriteOptions::new(&check)
    };
    stripe
        .add_or_update_metered_pricing("sub_m", &logs_plan(), 42, options)
        .await?;
    // Nothing to charge: no check, and Stripe's own key.
    stripe
        .add_or_update_metered_pricing(
            "sub_m",
            &logs_plan(),
            0,
            MeteredUsageWriteOptions::new(&check),
        )
        .await?;
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_m",
            "POST /subscription_items/si_logs/usage_records",
            "GET /subscriptions/sub_m",
            "POST /subscription_items/si_logs/usage_records",
        ]
    );
    assert_eq!(calls[1].form(), pairs(&[("quantity", "42")]));
    assert_eq!(calls[1].header("idempotency-key"), Some("report-1"));
    assert_eq!(calls[3].form(), pairs(&[("quantity", "0")]));
    assert!(calls[3]
        .header("idempotency-key")
        .is_some_and(|key| key.starts_with("stripe-node-retry-")));
    assert_eq!(*check.asked.lock(), vec![("cus_1".to_string(), false)]);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn usage_is_not_written_when_the_check_or_the_work_before_it_refuses() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let plan_item = json!([{"id": "si_logs", "price": {"id": "price_logs"}}]);
    mock.on(
        "GET /subscriptions/sub_m",
        vec![
            metered(plan_item.clone()),
            metered(plan_item),
            metered(json!([{"id": "", "price": {"id": "price_logs"}}])),
        ],
    );
    let refusing = Check {
        refuse: true,
        ..Check::default()
    };
    assert_eq!(
        stripe
            .add_or_update_metered_pricing(
                "sub_m",
                &logs_plan(),
                3,
                MeteredUsageWriteOptions::new(&refusing)
            )
            .await,
        Err(BillingError::PaymentRequired(
            "Add a payment method.".into()
        ))
    );
    let allowing = Check::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let failing = counted(&runs, Some(1));
    let options = MeteredUsageWriteOptions {
        before_usage_write: Some(failing.as_ref()),
        ..MeteredUsageWriteOptions::new(&allowing)
    };
    assert_eq!(
        stripe
            .add_or_update_metered_pricing("sub_m", &logs_plan(), 3, options)
            .await,
        Err(BillingError::BadData("not recorded".into()))
    );
    // An item on the plan without an id is no item.
    assert_eq!(
        stripe
            .add_or_update_metered_pricing(
                "sub_m",
                &logs_plan(),
                3,
                MeteredUsageWriteOptions::new(&allowing)
            )
            .await,
        Err(BillingError::BadData(SUBSCRIPTION_ITEM_NOT_FOUND.into()))
    );
    assert_eq!(mock.routes(), vec!["GET /subscriptions/sub_m"; 3]);
    Ok(())
}

#[tokio::test]
async fn a_plan_not_on_the_subscription_is_added_before_its_usage() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /subscriptions/sub_m",
        vec![metered(
            json!([{"id": "si_traces", "price": {"id": "price_traces"}}]),
        )],
    );
    mock.on(
        "POST /subscription_items",
        vec![reply(200, json!({"id": "si_new"}))],
    );
    let check = Check::default();
    let runs = Arc::new(AtomicUsize::new(0));
    let before = counted(&runs, None);
    let options = MeteredUsageWriteOptions {
        before_usage_write: Some(before.as_ref()),
        ..MeteredUsageWriteOptions::new(&check)
    };
    stripe
        .add_or_update_metered_pricing("sub_m", &logs_plan(), 9, options)
        .await?;
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_m",
            "POST /subscription_items",
            "POST /subscription_items/si_new/usage_records",
        ]
    );
    assert_eq!(
        calls[1].form(),
        pairs(&[("subscription", "sub_m"), ("price", "price_logs")])
    );
    assert_eq!(calls[2].form(), pairs(&[("quantity", "9")]));
    // The work before a write ran before each of the two writes.
    assert_eq!(runs.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test]
async fn retired_flat_rate_items_come_off_but_never_the_last_item() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let retired = |n: usize| json!({"id": format!("si_ret{n}"), "price": {"id": RETIRED_LICENSED_METERED_PRICE_IDS[n]}});
    let plan = json!({"id": "si_logs", "price": {"id": "price_logs"}});
    mock.on(
        "GET /subscriptions/sub_m",
        vec![
            metered(json!([retired(0), retired(1), plan.clone()])),
            metered(json!([retired(0), plan])),
            metered(json!([retired(0)])),
        ],
    );
    mock.on(
        "DELETE /subscription_items/si_ret1",
        vec![refusal(400, "invalid_request_error", None, "No such item")],
    );
    let check = Check::default();

    // One comes off; the other's refusal is logged, and the usage stands.
    stripe
        .add_or_update_metered_pricing(
            "sub_m",
            &logs_plan(),
            1,
            MeteredUsageWriteOptions::new(&check),
        )
        .await?;
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_m",
            "POST /subscription_items/si_logs/usage_records",
            "DELETE /subscription_items/si_ret0",
            "DELETE /subscription_items/si_ret1",
        ]
    );
    assert_eq!(calls[2].query, "proration_behavior=none");
    assert_eq!(calls[2].header("idempotency-key"), None);

    // The work before a write refusing keeps the item, logged.
    let runs = Arc::new(AtomicUsize::new(0));
    let failing_second = counted(&runs, Some(2));
    let options = MeteredUsageWriteOptions {
        before_usage_write: Some(failing_second.as_ref()),
        ..MeteredUsageWriteOptions::new(&check)
    };
    stripe
        .add_or_update_metered_pricing("sub_m", &logs_plan(), 1, options)
        .await?;
    assert_eq!(
        mock.routes(),
        [
            "GET /subscriptions/sub_m",
            "POST /subscription_items/si_ret0/usage_records",
        ]
        .map(|route| route.replace("si_ret0", "si_logs"))
    );
    mock.take_calls();

    // A subscription's last item stays, retired or not.
    let retired_plan = MeteredPlanPrice {
        product_type: ProductType::Profiles,
        price_id: Some(RETIRED_LICENSED_METERED_PRICE_IDS[0].to_string()),
    };
    stripe
        .add_or_update_metered_pricing(
            "sub_m",
            &retired_plan,
            1,
            MeteredUsageWriteOptions::new(&check),
        )
        .await?;
    assert_eq!(
        mock.routes(),
        [
            "GET /subscriptions/sub_m",
            "POST /subscription_items/si_ret0/usage_records",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_usage_record_stripe_may_have_counted_is_said_to_be_unknown() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let plan_item = json!([{"id": "si_logs", "price": {"id": "price_logs"}}]);
    mock.on("GET /subscriptions/sub_m", always(5, metered(plan_item)));
    // stripe-node sends a write three times on a 5xx or a 409, so each of the
    // first two calls ends on its third refusal; a 400 and a 429 are never
    // sent again.
    let mut answers = always(3, refusal(500, "api_error", None, "boom"));
    answers.extend(always(
        3,
        refusal(409, "idempotency_error", None, "Keys in use"),
    ));
    answers.push(refusal(
        400,
        "invalid_request_error",
        None,
        "Quantity too large",
    ));
    let too_many = refusal(429, "rate_limit_error", None, "Too many requests");
    let boom = refusal(500, "api_error", None, "boom");
    answers.extend([too_many.clone(), boom, too_many]);
    mock.on("POST /subscription_items/si_logs/usage_records", answers);
    let check = Check::default();
    let keyed = MeteredUsageWriteOptions {
        idempotency_key: Some("report-9"),
        ..MeteredUsageWriteOptions::new(&check)
    };
    assert_eq!(
        stripe
            .add_or_update_metered_pricing("sub_m", &logs_plan(), 5, keyed)
            .await,
        Err(BillingError::UsageWriteOutcomeUnknown(
            "Stripe may or may not have counted the usage record of 5 for subscription item si_logs (idempotency key report-9). Look the record up at Stripe before writing it again under another key. boom"
                .into()
        ))
    );
    assert_eq!(
        stripe
            .add_or_update_metered_pricing("sub_m", &logs_plan(), 5, MeteredUsageWriteOptions::new(&check))
            .await,
        Err(BillingError::UsageWriteOutcomeUnknown(
            "Stripe may or may not have counted the usage record of 5 for subscription item si_logs. Look the record up at Stripe before writing it again under another key. Keys in use"
                .into()
        ))
    );
    assert_eq!(
        stripe
            .add_or_update_metered_pricing(
                "sub_m",
                &logs_plan(),
                5,
                MeteredUsageWriteOptions::new(&check)
            )
            .await,
        Err(BillingError::UsageWriteRefused {
            status: 400,
            message: "Quantity too large".into()
        })
    );
    // Stripe looks at its limits before it looks at the key: the answer is no
    // refusal of the record, and does not say what became of an earlier try.
    let keyed = MeteredUsageWriteOptions {
        idempotency_key: Some("report-9"),
        ..MeteredUsageWriteOptions::new(&check)
    };
    let plan = logs_plan();
    let write = || stripe.add_or_update_metered_pricing("sub_m", &plan, 5, keyed);
    assert_eq!(
        write().await,
        Err(BillingError::StripeApi {
            status: 429,
            message: "Too many requests".into()
        })
    );
    assert!(matches!(
        write().await,
        Err(BillingError::UsageWriteOutcomeUnknown(message)) if message.ends_with("Too many requests")
    ));
    let writes = mock
        .routes()
        .iter()
        .filter(|route| route.as_str() == "POST /subscription_items/si_logs/usage_records")
        .count();
    assert_eq!(writes, 3 + 3 + 1 + 1 + 2);
    Ok(())
}

// ---------------------------------------------------------------------------
// Payment methods
// ---------------------------------------------------------------------------

fn method(id: &str, kind: &str, last4: &str, is_default: bool) -> PaymentMethod {
    PaymentMethod {
        id: id.into(),
        payment_method_type: kind.into(),
        last4_digits: last4.into(),
        is_default,
    }
}

/// The four lists `getPaymentMethods` reads, in its order.
fn methods_listed(cards: Value, sepa: Value, us_bank: Value, bacs: Value) -> Vec<Reply> {
    [cards, sepa, us_bank, bacs]
        .into_iter()
        .map(|data| list(data, false))
        .collect()
}

fn customer(default: Value) -> Reply {
    reply(
        200,
        json!({"id": "cus_1", "invoice_settings": {"default_payment_method": default}}),
    )
}

#[tokio::test]
async fn payment_methods_are_listed_as_node_lists_them_the_default_first() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /payment_methods",
        methods_listed(
            json!([
                {"id": "pm_card", "card": {"brand": "visa", "last4": "4242"}},
                {"id": "pm_plain", "card": {}},
            ]),
            json!([{"id": "pm_sepa", "sepa_debit": {"last4": "3000"}}]),
            json!([{"id": "pm_us", "us_bank_account": {"last4": "6789"}}]),
            json!([{"id": "pm_bacs", "bacs_debit": {}}]),
        ),
    );
    mock.on("GET /customers/cus_1", vec![customer(json!("pm_us"))]);
    assert_eq!(
        stripe.get_payment_methods("cus_1").await?,
        vec![
            method("pm_us", "US Bank Account", "6789", true),
            method("pm_card", "visa", "4242", false),
            method("pm_plain", "Card", "xxxx", false),
            method("pm_bacs", "UK Bank Account", "xxxx", false),
            method("pm_sepa", "EU Bank Account", "3000", false),
        ]
    );
    let calls = mock.take_calls();
    let asked: Vec<(String, String)> = calls
        .iter()
        .map(|call| (call.route(), call.query.clone()))
        .collect();
    let mut expected: Vec<(String, String)> = PAYMENT_METHOD_TYPES
        .iter()
        .map(|kind| {
            (
                "GET /payment_methods".to_string(),
                format!("customer=cus_1&type={kind}&limit=100"),
            )
        })
        .collect();
    expected.push(("GET /customers/cus_1".to_string(), String::new()));
    assert_eq!(asked, expected);
    Ok(())
}

#[tokio::test]
async fn a_customer_without_a_default_has_its_first_method_made_the_default() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let card = json!([{"id": "pm_first", "card": {"brand": "mastercard", "last4": "4444"}}]);
    mock.on(
        "GET /payment_methods",
        [
            methods_listed(card.clone(), json!([]), json!([]), json!([])),
            methods_listed(card.clone(), json!([]), json!([]), json!([])),
            methods_listed(card, json!([]), json!([]), json!([])),
            methods_listed(json!([]), json!([]), json!([]), json!([])),
        ]
        .concat(),
    );
    mock.on(
        "GET /customers/cus_1",
        vec![
            // Made the default, and the subscriptions follow it.
            customer(Value::Null),
            customer(json!("pm_first")),
            // Made the default; the subscriptions could not be read.
            customer(Value::Null),
            customer(json!("pm_first")),
            // A deleted customer has no invoice settings to keep a default in.
            reply(200, json!({"id": "cus_1", "deleted": true})),
            // No methods: nothing to make the default.
            customer(Value::Null),
        ],
    );
    mock.on(
        "GET /subscriptions",
        vec![
            list(
                json!([{"id": "sub_1", "status": "active", "default_payment_method": "pm_old"}]),
                false,
            ),
            refusal(400, "invalid_request_error", None, "No such customer"),
        ],
    );
    let made_default = vec![method("pm_first", "mastercard", "4444", true)];
    assert_eq!(stripe.get_payment_methods("cus_1").await?, made_default);
    let routes = mock.routes();
    assert_eq!(
        routes[4..],
        [
            "GET /customers/cus_1",
            "POST /customers/cus_1",
            "GET /customers/cus_1",
            "GET /subscriptions",
            "POST /subscriptions/sub_1",
        ]
    );
    let calls = mock.take_calls();
    assert_eq!(
        calls[5].form(),
        pairs(&[("invoice_settings[default_payment_method]", "pm_first")])
    );
    assert_eq!(calls[7].query, "customer=cus_1&status=all&limit=100");
    assert_eq!(calls[8].form(), pairs(&[("default_payment_method", "")]));

    // A sync that fails is logged: the default stands.
    assert_eq!(stripe.get_payment_methods("cus_1").await?, made_default);
    mock.take_calls();
    assert_eq!(
        stripe.get_payment_methods("cus_1").await?,
        vec![method("pm_first", "mastercard", "4444", false)]
    );
    assert!(stripe.get_payment_methods("cus_1").await?.is_empty());
    assert!(!mock.routes().iter().any(|route| route.starts_with("POST")));
    Ok(())
}

#[tokio::test]
async fn having_a_payment_method_needs_one_of_any_type() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /payment_methods",
        vec![
            list(json!([]), false),
            list(json!([]), false),
            list(json!([{"id": "pm_us"}]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    assert!(stripe.has_payment_methods("cus_1").await?);
    assert!(!stripe.has_payment_methods("cus_1").await?);
    let queries: Vec<String> = mock.calls().into_iter().map(|call| call.query).collect();
    let mut expected: Vec<String> = PAYMENT_METHOD_TYPES[..3]
        .iter()
        .map(|kind| format!("customer=cus_1&type={kind}&limit=1"))
        .collect();
    expected.extend(
        PAYMENT_METHOD_TYPES
            .iter()
            .map(|kind| format!("customer=cus_1&type={kind}&limit=1")),
    );
    assert_eq!(queries, expected);
    Ok(())
}

#[tokio::test]
async fn only_a_method_the_customer_holds_is_made_the_default() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let not_owned = Err(BillingError::BadData(PAYMENT_METHOD_NOT_OWNED.into()));
    assert_eq!(
        stripe.make_payment_method_default("cus_1", "").await,
        not_owned
    );
    assert_eq!(
        stripe.make_payment_method_default("", "pm_1").await,
        not_owned
    );
    assert!(mock.calls().is_empty());

    mock.on(
        "GET /payment_methods/pm_gone",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "No such PaymentMethod: 'pm_gone'",
        )],
    );
    mock.on(
        "GET /payment_methods/pm_other",
        vec![reply(
            200,
            json!({"id": "pm_other", "customer": "cus_other"}),
        )],
    );
    mock.on(
        "GET /payment_methods/pm_loose",
        vec![reply(200, json!({"id": "pm_loose", "customer": null}))],
    );
    mock.on(
        "GET /payment_methods/pm_down",
        always(read_requests(), refusal(503, "api_error", None, "down")),
    );
    mock.on(
        "GET /payment_methods/pm_bad",
        vec![refusal(
            400,
            "invalid_request_error",
            Some("parameter_invalid"),
            "Bad id",
        )],
    );
    mock.on(
        "GET /payment_methods/pm_1",
        vec![reply(
            200,
            json!({"id": "pm_1", "customer": {"id": "cus_1"}}),
        )],
    );
    mock.on(
        "GET /customers/cus_1",
        vec![reply(200, json!({"id": "cus_1", "deleted": true}))],
    );
    assert_eq!(
        stripe.make_payment_method_default("cus_1", "pm_gone").await,
        not_owned
    );
    assert_eq!(
        stripe
            .make_payment_method_default("cus_1", "pm_other")
            .await,
        not_owned
    );
    assert_eq!(
        stripe
            .make_payment_method_default("cus_1", "pm_loose")
            .await,
        not_owned
    );
    assert_eq!(
        stripe.make_payment_method_default("cus_1", "pm_down").await,
        Err(unreachable_read())
    );
    assert_eq!(
        stripe.make_payment_method_default("cus_1", "pm_bad").await,
        Err(stripe_refused(400, "Bad id"))
    );
    mock.take_calls();
    stripe.make_payment_method_default("cus_1", "pm_1").await?;
    assert_eq!(
        mock.routes(),
        [
            "GET /payment_methods/pm_1",
            "POST /customers/cus_1",
            "GET /customers/cus_1",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn subscriptions_pinning_another_method_are_unpinned() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /customers/cus_1",
        vec![
            customer(json!({"id": "pm_new"})),
            customer(Value::Null),
            customer(json!("pm_new")),
        ],
    );
    mock.on(
        "GET /subscriptions",
        vec![
            list(
                json!([
                    {"id": "sub_done", "status": "canceled", "default_payment_method": "pm_old"},
                    {"id": "sub_stale", "status": "active", "default_payment_method": "pm_old"},
                    {"id": "sub_incomplete", "status": "incomplete", "default_payment_method": "pm_old"},
                    {"id": "sub_source", "status": "past_due", "default_payment_method": "pm_new", "default_source": "card_1"},
                    {"id": "sub_both", "status": "trialing", "default_payment_method": {"id": "pm_old"}, "default_source": "src_1"},
                    {"id": "sub_fine", "status": "active", "default_payment_method": null},
                ]),
                false,
            ),
            list(
                json!([{"id": "sub_stale", "status": "active", "default_payment_method": "pm_old"}]),
                false,
            ),
        ],
    );
    mock.on(
        "POST /subscriptions/sub_stale",
        vec![
            reply(200, json!({})),
            refusal(400, "invalid_request_error", None, "No such subscription"),
        ],
    );
    assert_eq!(
        stripe
            .sync_subscription_payment_methods_with_customer_default("cus_1")
            .await?,
        ["sub_stale", "sub_source", "sub_both"]
    );
    let calls = mock.take_calls();
    let posts: Vec<(String, Vec<(String, String)>)> = calls
        .iter()
        .filter(|call| call.method == "POST")
        .map(|call| (call.path.clone(), call.form()))
        .collect();
    assert_eq!(
        posts,
        vec![
            (
                "/subscriptions/sub_stale".to_string(),
                pairs(&[("default_payment_method", "")])
            ),
            (
                "/subscriptions/sub_source".to_string(),
                pairs(&[("default_source", "")])
            ),
            (
                "/subscriptions/sub_both".to_string(),
                pairs(&[("default_payment_method", ""), ("default_source", "")])
            ),
        ]
    );
    // No default: nothing to move to.
    assert!(stripe
        .sync_subscription_payment_methods_with_customer_default("cus_1")
        .await?
        .is_empty());
    assert_eq!(mock.take_calls().len(), 1);
    assert_eq!(
        stripe
            .sync_subscription_payment_methods_with_customer_default("cus_1")
            .await,
        Err(BillingError::BadData("No such subscription".into()))
    );
    Ok(())
}

#[tokio::test]
async fn a_method_is_detached_unless_it_is_the_customers_last() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let owned = |id: &str| reply(200, json!({"id": id, "customer": "cus_1"}));
    mock.on(
        "GET /payment_methods/pm_1",
        vec![owned("pm_1"), owned("pm_1"), owned("pm_1")],
    );
    mock.on("GET /payment_methods/pm_2", vec![owned("pm_2")]);
    let one = json!([{"id": "pm_1", "card": {"brand": "visa", "last4": "4242"}}]);
    let two = json!([
        {"id": "pm_1", "card": {"brand": "visa", "last4": "4242"}},
        {"id": "pm_2", "card": {"brand": "amex", "last4": "0005"}},
    ]);
    mock.on(
        "GET /payment_methods",
        [
            methods_listed(one, json!([]), json!([]), json!([])),
            methods_listed(two.clone(), json!([]), json!([]), json!([])),
            methods_listed(two.clone(), json!([]), json!([]), json!([])),
            methods_listed(two, json!([]), json!([]), json!([])),
        ]
        .concat(),
    );
    mock.on(
        "GET /customers/cus_1",
        vec![
            customer(json!("pm_1")),
            // Detaching the default: the other is made the default.
            customer(json!("pm_1")),
            customer(json!("pm_2")),
            // Detaching another: the subscriptions could not be synced.
            customer(json!("pm_1")),
            refusal(500, "api_error", None, "down").with_header("stripe-should-retry", "false"),
            refusal(400, "invalid_request_error", None, "No such customer"),
            // The detach refused.
            customer(json!("pm_1")),
        ],
    );
    mock.on("GET /subscriptions", vec![list(json!([]), false)]);
    mock.on(
        "POST /payment_methods/pm_1/detach",
        vec![
            reply(200, json!({"id": "pm_1"})),
            refusal(400, "invalid_request_error", None, "Already detached"),
        ],
    );
    assert_eq!(
        stripe.delete_payment_method("cus_1", "pm_x").await,
        Err(BillingError::BadData(PAYMENT_METHOD_NOT_OWNED.into()))
    );
    mock.take_calls();
    assert_eq!(
        stripe.delete_payment_method("cus_1", "pm_1").await,
        Err(BillingError::BadData(
            MIN_REQUIRED_PAYMENT_METHOD_NOT_MET.into()
        ))
    );
    mock.take_calls();
    stripe.delete_payment_method("cus_1", "pm_1").await?;
    let calls = mock.take_calls();
    let routes: Vec<String> = calls.iter().map(|call| call.route()).collect();
    assert_eq!(
        routes[6..],
        [
            "POST /payment_methods/pm_1/detach",
            "POST /customers/cus_1",
            "GET /customers/cus_1",
            "GET /subscriptions",
        ]
    );
    assert_eq!(
        calls[7].form(),
        pairs(&[("invoice_settings[default_payment_method]", "pm_2")])
    );
    // The default stays: only the subscriptions are synced, and that failing
    // is logged.
    stripe.delete_payment_method("cus_1", "pm_2").await?;
    assert!(!mock
        .take_calls()
        .iter()
        .any(|call| call.route() == "POST /customers/cus_1"));
    assert_eq!(
        stripe.delete_payment_method("cus_1", "pm_1").await,
        Err(stripe_refused(400, "Already detached"))
    );
    Ok(())
}

#[tokio::test]
async fn a_setup_intent_hands_back_its_client_secret() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let secret = ["seti_1", "_secret_", "abc"].concat();
    mock.on(
        "POST /setup_intents",
        vec![
            reply(200, json!({"id": "seti_1", "client_secret": secret})),
            reply(200, json!({"id": "seti_2", "client_secret": null})),
            refusal(
                400,
                "invalid_request_error",
                None,
                "No such customer: 'cus_1'",
            ),
        ],
    );
    assert_eq!(stripe.get_setup_intent_secret("cus_1").await?, secret);
    assert_eq!(mock.calls()[0].form(), pairs(&[("customer", "cus_1")]));
    assert_eq!(
        stripe.get_setup_intent_secret("cus_1").await,
        Err(BillingError::Api(CLIENT_SECRET_MISSING.into()))
    );
    assert_eq!(
        stripe.get_setup_intent_secret("cus_1").await,
        Err(stripe_refused(400, "No such customer: 'cus_1'"))
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Invoices
// ---------------------------------------------------------------------------

#[tokio::test]
async fn invoices_are_listed_oldest_first_and_read_and_voided_one_by_one() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let invoice = |id: &str, created: i64| {
        json!({
            "id": id,
            "amount_due": 2500,
            "currency": "usd",
            "subscription": "sub_1",
            "status": "paid",
            "invoice_pdf": format!("https://pay.example/{id}.pdf"),
            "customer": "cus_1",
            "created": created,
            "number": format!("N-{id}"),
            "payment_intent": format!("pi_{id}"),
        })
    };
    mock.on(
        "GET /invoices",
        vec![list(
            json!([
                invoice("in_new", 1_700_000_200),
                invoice("in_old", 1_700_000_100)
            ]),
            false,
        )],
    );
    mock.on(
        "GET /invoices/in_old",
        vec![reply(200, invoice("in_old", 1_700_000_100))],
    );
    mock.on(
        "POST /invoices/in_old/void",
        vec![
            reply(200, json!({"id": "in_old", "status": "void"})),
            refusal(
                400,
                "invalid_request_error",
                None,
                "You can only void open invoices.",
            ),
        ],
    );
    let listed = stripe.get_invoices("cus_1").await?;
    assert_eq!(
        listed.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
        ["in_old", "in_new"]
    );
    let oldest = &listed[0];
    assert_eq!(oldest.amount, 2500);
    assert_eq!(oldest.currency_code, "usd");
    assert_eq!(oldest.status, "paid");
    assert_eq!(oldest.downloadable_link, "https://pay.example/in_old.pdf");
    assert_eq!(oldest.customer_id, "cus_1");
    assert_eq!(oldest.invoice_number.as_deref(), Some("N-in_old"));
    // Node's getInvoices writes the payment intent where Invoice has none.
    assert_eq!(oldest.payment_intent_id, None);
    let read = stripe.get_invoice("cus_1", "in_old").await?;
    assert_eq!(read.payment_intent_id.as_deref(), Some("pi_in_old"));
    assert_eq!(read.invoice_date, oldest.invoice_date);
    stripe.void_invoice("in_old").await?;
    assert_eq!(
        stripe.void_invoice("in_old").await,
        Err(stripe_refused(400, "You can only void open invoices."))
    );
    let calls = mock.calls();
    assert_eq!(calls[0].query, "customer=cus_1&limit=100");
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /invoices",
            "GET /invoices/in_old",
            "POST /invoices/in_old/void",
            "POST /invoices/in_old/void",
        ]
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// A project's customer and subscriptions, as ProjectService.onCreateSuccess
// makes them
// ---------------------------------------------------------------------------

#[tokio::test]
async fn a_projects_customer_keeps_its_id_and_the_invoice_footer() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /customers",
        vec![
            reply(200, json!({"id": "cus_new"})),
            refusal(
                400,
                "invalid_request_error",
                Some("email_invalid"),
                "Invalid email address",
            ),
        ],
    );
    let customer = NewCustomer {
        name: "Acme & Co",
        id: "project-1",
        email: "ops@acme.test",
    };
    assert_eq!(stripe.create_customer(customer).await?, "cus_new");
    let calls = mock.take_calls();
    assert_eq!(
        calls[0].form(),
        pairs(&[
            ("name", "Acme & Co"),
            ("email", "ops@acme.test"),
            ("metadata[id]", "project-1"),
            ("invoice_settings[footer]", DEFAULT_STRIPE_INVOICE_FOOTER),
        ])
    );
    // Every invoice says how telemetry is billed, in Node's words.
    assert!(DEFAULT_STRIPE_INVOICE_FOOTER.starts_with(
        "Telemetry ingest is billed in $0.01 units based on GB ingested and retention days"
    ));
    assert!(calls[0]
        .header("idempotency-key")
        .is_some_and(|key| key.starts_with("stripe-node-retry-")));
    // A refusal is handed on as stripe-node throws it.
    assert_eq!(
        stripe.create_customer(customer).await,
        Err(stripe_refused(400, "Invalid email address"))
    );
    Ok(())
}

/// A metered plan whose reports are kept; a failing one refuses each.
#[derive(Debug)]
struct Plan {
    price: MeteredPlanPrice,
    reports: Arc<Mutex<Vec<(String, String)>>>,
    fail: bool,
}

#[async_trait]
impl ServerMeteredPlan for Plan {
    fn price(&self) -> MeteredPlanPrice {
        self.price.clone()
    }

    async fn report_quantity_to_billing_provider(
        &self,
        project_id: &str,
        options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError> {
        self.reports.lock().push((
            format!("{} {project_id}", self.price.product_type.as_str()),
            options
                .metered_plan_subscription_id
                .unwrap_or_default()
                .to_string(),
        ));
        if self.fail {
            return Err(BillingError::PaymentRequired(
                "Add a payment method.".into(),
            ));
        }
        Ok(())
    }
}

/// The metered plans, as `MeteredPlanUtil.getAllMeteredPlans` lists them:
/// watched tables without a price.
fn metered_plans(reports: &Arc<Mutex<Vec<(String, String)>>>) -> Vec<Arc<dyn ServerMeteredPlan>> {
    [
        (ProductType::ActiveMonitoring, Some("price_monitors")),
        (ProductType::WatchedTables, None),
        (ProductType::Logs, Some("price_logs")),
    ]
    .into_iter()
    .map(|(product_type, price_id)| {
        Arc::new(Plan {
            price: MeteredPlanPrice {
                product_type,
                price_id: price_id.map(str::to_string),
            },
            reports: Arc::clone(reports),
            fail: false,
        }) as Arc<dyn ServerMeteredPlan>
    })
    .collect()
}

fn growth() -> SubscriptionPlan {
    SubscriptionPlan::from_env_value("Growth,price_gm,price_gy,22,220,2,14")
}

fn subscription_created(id: &str) -> Reply {
    reply(200, json!({"id": id, "object": "subscription"}))
}

#[tokio::test]
async fn a_new_project_is_subscribed_to_its_plan_and_the_metered_plans() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /subscriptions",
        vec![
            subscription_created("sub_flat"),
            subscription_created("sub_metered"),
        ],
    );
    let reports = Arc::new(Mutex::new(Vec::new()));
    let plans = metered_plans(&reports);
    let plan = growth();
    let before = Utc::now();
    let subscribed = stripe
        .subscribe_to_plan(SubscribeToPlan {
            project_id: "project-1",
            customer_id: "cus_1",
            server_metered_plans: &plans,
            plan: &plan,
            quantity: 1,
            is_yearly: false,
            trial: Trial::PlansTrial,
            default_payment_method_id: None,
            promo_code: Some("WELCOME"),
        })
        .await?;
    assert_eq!(subscribed.subscription_id, "sub_flat");
    assert_eq!(subscribed.metered_subscription_id, "sub_metered");
    // The plan's 14 days, from now.
    let ends = subscribed.trial_ends_at.ok_or("a trial")?;
    assert!(ends >= before + TimeDelta::days(14) && ends <= Utc::now() + TimeDelta::days(14));
    let trial_end = ends.timestamp().to_string();

    let calls = mock.take_calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0].form(),
        pairs(&[
            ("customer", "cus_1"),
            ("items[0][price]", "price_gm"),
            ("items[0][quantity]", "1"),
            ("proration_behavior", "always_invoice"),
            ("trial_end", trial_end.as_str()),
            ("coupon", "WELCOME"),
        ])
    );
    // Only the plans with a price are items; every plan reports.
    assert_eq!(
        calls[1].form(),
        pairs(&[
            ("customer", "cus_1"),
            ("proration_behavior", "always_invoice"),
            ("items[0][price]", "price_monitors"),
            ("items[1][price]", "price_logs"),
            ("trial_end", trial_end.as_str()),
            ("coupon", "WELCOME"),
        ])
    );
    assert_ne!(
        calls[0].header("idempotency-key"),
        calls[1].header("idempotency-key")
    );
    assert_eq!(
        *reports.lock(),
        [
            (
                "Active Monitoring project-1".to_string(),
                "sub_metered".to_string()
            ),
            (
                "Watched Tables project-1".to_string(),
                "sub_metered".to_string()
            ),
            ("Logs project-1".to_string(), "sub_metered".to_string()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_trial_is_a_trial_only_while_it_is_ahead() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /subscriptions",
        (0..6)
            .map(|n| subscription_created(&format!("sub_{n}")))
            .collect(),
    );
    let plan = growth();
    let request = |trial: Trial| SubscribeToPlan {
        project_id: "project-1",
        customer_id: "cus_1",
        server_metered_plans: &[],
        plan: &plan,
        quantity: 3,
        is_yearly: true,
        trial,
        default_payment_method_id: Some("pm_1"),
        promo_code: Some(""),
    };
    // A trial a plan change hands over, still ahead: kept to the second.
    let handed_over =
        DateTime::from_timestamp(Utc::now().timestamp() + 3_600, 0).ok_or("a date")?;
    let handed_over_end = handed_over.timestamp().to_string();
    let kept = stripe
        .subscribe_to_plan(request(Trial::Until(handed_over)))
        .await?;
    assert_eq!(kept.trial_ends_at, Some(handed_over));
    // One that has ended, or none: billed from now.
    let ended = stripe
        .subscribe_to_plan(request(Trial::Until(Utc::now() - TimeDelta::days(1))))
        .await?;
    assert_eq!(ended.trial_ends_at, None);
    assert_eq!(
        stripe
            .subscribe_to_plan(request(Trial::None))
            .await?
            .trial_ends_at,
        None
    );

    let calls = mock.take_calls();
    assert_eq!(
        calls[0].form(),
        pairs(&[
            ("customer", "cus_1"),
            ("items[0][price]", "price_gy"),
            ("items[0][quantity]", "3"),
            ("proration_behavior", "always_invoice"),
            ("trial_end", handed_over_end.as_str()),
            ("default_payment_method", "pm_1"),
        ])
    );
    // Without metered plans, the metered subscription has no items.
    assert_eq!(
        calls[1].form(),
        pairs(&[
            ("customer", "cus_1"),
            ("proration_behavior", "always_invoice"),
            ("trial_end", handed_over_end.as_str()),
            ("default_payment_method", "pm_1"),
        ])
    );
    for call in &calls[2..] {
        assert!(call
            .form()
            .contains(&("trial_end".to_string(), "now".to_string())));
    }
    Ok(())
}

/// The trial of a customer who already pays is extended without billing the usage of the period
/// they are in: each usage price goes and comes back without it. It comes back with the tax rates
/// and the metadata set on it, so later invoices charge the tax they charged before (#18595).
#[tokio::test]
async fn a_longer_trial_keeps_the_tax_rates_and_metadata_of_each_usage_price() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let price = |id: &str, usage: &str| json!({"id": id, "recurring": {"usage_type": usage}});
    let vat = json!({"id": "txr_vat", "object": "tax_rate", "percentage": 20.0});
    let usage = json!([
        {
            "id": "si_logs",
            "price": price("price_logs", "metered"),
            "tax_rates": [vat, {"id": "txr_city"}],
            "metadata": {"costCentre": "observability"},
        },
        {"id": "si_traces", "price": price("price_traces", "metered"), "tax_rates": [], "metadata": {}},
        {"id": "si_seats", "price": price("price_seats", "licensed"), "tax_rates": [vat], "metadata": {}},
    ]);
    mock.on(
        "GET /subscriptions/sub_1",
        vec![subscription("active", usage, Value::Null)],
    );
    let now = Utc::now();
    let trial_ends_at = now + TimeDelta::days(30);
    stripe
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: "sub_plan",
            metered_subscription_id: Some("sub_1"),
            trial_ends_at,
            now,
        })
        .await?;

    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_plan",
            "GET /subscriptions/sub_1",
            "POST /subscriptions/sub_1",
            "POST /subscriptions/sub_1",
            "POST /subscriptions/sub_plan",
        ]
    );
    assert_eq!(
        calls[2].form(),
        pairs(&[
            ("items[0][id]", "si_logs"),
            ("items[0][deleted]", "true"),
            ("items[0][clear_usage]", "true"),
            ("items[1][id]", "si_traces"),
            ("items[1][deleted]", "true"),
            ("items[1][clear_usage]", "true"),
            ("items[2][price]", "price_logs"),
            ("items[2][tax_rates][0]", "txr_vat"),
            ("items[2][tax_rates][1]", "txr_city"),
            ("items[2][metadata][costCentre]", "observability"),
            ("items[3][price]", "price_traces"),
            ("proration_behavior", "none"),
        ])
    );
    let trial_end = trial_ends_at.timestamp().to_string();
    for moved in &calls[3..] {
        assert_eq!(
            moved.form(),
            pairs(&[
                ("trial_end", trial_end.as_str()),
                ("proration_behavior", "none"),
            ])
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_plans_trial_days_decide_the_trial_as_nodes_do() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /subscriptions",
        (0..4)
            .map(|n| subscription_created(&format!("sub_{n}")))
            .collect(),
    );
    let subscribe = |plan: &SubscriptionPlan| {
        let plan = plan.clone();
        let stripe = &stripe;
        async move {
            stripe
                .subscribe_to_plan(SubscribeToPlan {
                    project_id: "project-1",
                    customer_id: "cus_1",
                    server_metered_plans: &[],
                    plan: &plan,
                    quantity: 1,
                    is_yearly: false,
                    trial: Trial::PlansTrial,
                    default_payment_method_id: None,
                    promo_code: None,
                })
                .await
        }
    };
    // No trial days, or days that are not a number: no trial.
    let none = SubscriptionPlan::from_env_value("Free,price_fm,price_fy,0,0,1,0");
    assert_eq!(subscribe(&none).await?.trial_ends_at, None);
    let unreadable = SubscriptionPlan::from_env_value("Free,price_fm,price_fy,0,0,1,soon");
    assert_eq!(subscribe(&unreadable).await?.trial_ends_at, None);
    assert_eq!(mock.take_calls().len(), 4);
    // Fewer than none: PositiveNumber's refusal, before anything is created.
    let negative = SubscriptionPlan::from_env_value("Free,price_fm,price_fy,0,0,1,-3");
    assert_eq!(
        subscribe(&negative).await,
        Err(BillingError::BadData(
            "positiveNumber cannot be less than 0".into()
        ))
    );
    // A plan without a monthly price sends none.
    let priceless = SubscriptionPlan::from_env_value("Custom");
    mock.on(
        "POST /subscriptions",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "Missing required param: items[0][price].",
        )],
    );
    assert_eq!(
        subscribe(&priceless).await,
        Err(stripe_refused(
            400,
            "Missing required param: items[0][price]."
        ))
    );
    let calls = mock.take_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].form(),
        pairs(&[
            ("customer", "cus_1"),
            ("items[0][quantity]", "1"),
            ("proration_behavior", "always_invoice"),
            ("trial_end", "now"),
        ])
    );
    Ok(())
}

#[tokio::test]
async fn a_metered_subscription_keeps_its_metadata_and_stops_at_a_failed_report() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "POST /subscriptions",
        vec![
            subscription_created("sub_m1"),
            subscription_created("sub_m2"),
            refusal(400, "invalid_request_error", None, "No such coupon: 'NOPE'"),
        ],
    );
    let reports = Arc::new(Mutex::new(Vec::new()));
    let mut plans = metered_plans(&reports);
    let trial_date = Some(Utc::now() + TimeDelta::days(3));
    let request = SubscribeToMeteredPlan {
        project_id: "project-1",
        customer_id: "cus_1",
        server_metered_plans: &plans,
        trial_date,
        default_payment_method_id: None,
        promo_code: None,
        metadata: &[("replaces", "sub_old"), ("project id", "project-1")],
    };
    assert_eq!(
        stripe.subscribe_to_metered_plan(request).await?,
        MeteredSubscription {
            metered_subscription_id: "sub_m1".into(),
            trial_ends_at: trial_date,
        }
    );
    let form = mock.take_calls()[0].form();
    assert_eq!(
        form[form.len() - 2..],
        pairs(&[
            ("metadata[replaces]", "sub_old"),
            ("metadata[project id]", "project-1")
        ])
    );
    assert_eq!(reports.lock().len(), 3);

    // The plans report one by one; a report that fails stops the rest.
    reports.lock().clear();
    plans.insert(
        1,
        Arc::new(Plan {
            price: MeteredPlanPrice {
                product_type: ProductType::Traces,
                price_id: Some("price_traces".into()),
            },
            reports: Arc::clone(&reports),
            fail: true,
        }),
    );
    let failing = SubscribeToMeteredPlan {
        project_id: "project-1",
        customer_id: "cus_1",
        server_metered_plans: &plans,
        trial_date,
        default_payment_method_id: None,
        promo_code: None,
        metadata: &[],
    };
    assert_eq!(
        stripe.subscribe_to_metered_plan(failing).await,
        Err(BillingError::PaymentRequired(
            "Add a payment method.".into()
        ))
    );
    assert_eq!(reports.lock().len(), 2);
    // Stripe's refusal is handed on, and nothing reports.
    reports.lock().clear();
    let coupon = SubscribeToMeteredPlan {
        promo_code: Some("NOPE"),
        ..failing
    };
    assert_eq!(
        stripe.subscribe_to_metered_plan(coupon).await,
        Err(stripe_refused(400, "No such coupon: 'NOPE'"))
    );
    assert!(reports.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_promo_code_is_valid_as_stripe_says_and_refused_in_its_words() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    mock.on(
        "GET /coupons/WELCOME%2010",
        vec![
            reply(200, json!({"id": "WELCOME 10", "valid": true})),
            reply(200, json!({"id": "WELCOME 10", "valid": false})),
            reply(200, json!({"id": "WELCOME 10"})),
            refusal(
                404,
                "invalid_request_error",
                Some("resource_missing"),
                "No such coupon: 'WELCOME 10'",
            ),
            reply(400, json!({"error": {"type": "invalid_request_error"}})),
        ],
    );
    assert!(stripe.is_promo_code_valid("WELCOME 10").await?);
    assert!(!stripe.is_promo_code_valid("WELCOME 10").await?);
    assert!(!stripe.is_promo_code_valid("WELCOME 10").await?);
    assert_eq!(
        stripe.is_promo_code_valid("WELCOME 10").await,
        Err(BillingError::BadData("No such coupon: 'WELCOME 10'".into()))
    );
    assert_eq!(
        stripe.is_promo_code_valid("WELCOME 10").await,
        Err(BillingError::BadData(PROMO_CODE_INVALID.into()))
    );
    // One read each: Node's isPromoCodeValid is not readPaymentProvider.
    assert_eq!(mock.calls().len(), 5);
    assert_eq!(mock.calls()[0].header("idempotency-key"), None);

    let unreachable = StripeBillingProvider::new(KEY, Some("http://127.0.0.1:9/v1".to_string()))?
        .with_retry_scale_ms(1);
    assert_eq!(
        unreachable.is_promo_code_valid("WELCOME").await,
        Err(BillingError::BadData(
            "An error occurred with our connection to Stripe. Request was retried 2 times.".into()
        ))
    );
    Ok(())
}

/// The routes of the requests of `calls` that write something, in order.
fn written(calls: &[Call]) -> Vec<String> {
    calls
        .iter()
        .filter(|call| call.method == "POST")
        .map(Call::route)
        .collect()
}

/// A prepaid balance's invoice takes none of the customer's discounts. Stripe does not charge it
/// on its own, and its metadata names the recharge it is for, whose key it is made under
/// (#18233).
fn assert_makes_a_prepaid_invoice(call: &Call, customer_id: &str) -> TestResult {
    let mut form = call.form();
    let (name, recharge_id) = form.pop().ok_or("an empty form")?;
    assert_eq!(name, "metadata[rechargeId]");
    assert!(Uuid::parse_str(&recharge_id).is_ok(), "{recharge_id}");
    let expected = [
        ("customer", customer_id),
        ("auto_advance", "false"),
        ("collection_method", "charge_automatically"),
        ("discounts", ""),
    ];
    assert_eq!(form, pairs(&expected));
    let key = format!("recharge-{recharge_id}-invoice");
    assert_eq!(call.header("idempotency-key"), Some(key.as_str()));
    Ok(())
}

#[tokio::test]
async fn prepaid_invoice_clears_discounts_and_voids_on_discount_or_payment_failure() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    // 1. Happy path: clears customer discounts (`discounts=""`), marks line item
    //    non-discountable (`discountable=false`), finalizes, and pays.
    mock.on(
        "POST /invoices",
        vec![
            reply(200, json!({"id": "in_ok"})),
            reply(200, json!({})),
            reply(200, json!({"id": "in_disc_open"})),
            reply(200, json!({"id": "in_disc_paid"})),
            reply(200, json!({"id": "in_pay_fail"})),
        ],
    );
    mock.on(
        "POST /invoiceitems",
        vec![
            reply(200, json!({"id": "ii_1"})),
            reply(200, json!({"id": "ii_2"})),
            reply(200, json!({"id": "ii_3"})),
            reply(200, json!({"id": "ii_4"})),
        ],
    );
    mock.on(
        "POST /invoices/in_ok/finalize",
        vec![reply(
            200,
            json!({"id": "in_ok", "status": "open", "total_discount_amounts": []}),
        )],
    );
    mock.on(
        "POST /invoices/in_ok/pay",
        vec![reply(200, json!({"id": "in_ok", "status": "paid"}))],
    );
    mock.on(
        "POST /invoices/in_disc_open/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_disc_open",
                "status": "open",
                "total_discount_amounts": [{"amount": 2500}]
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_disc_open/void",
        vec![reply(200, json!({"id": "in_disc_open", "status": "void"}))],
    );
    mock.on(
        "POST /invoices/in_disc_paid/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_disc_paid",
                "status": "paid",
                "total_discount_amounts": [{"amount": 2500}]
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_pay_fail/finalize",
        vec![reply(200, json!({"id": "in_pay_fail", "status": "open"}))],
    );
    mock.on(
        "POST /invoices/in_pay_fail/pay",
        vec![refusal(
            402,
            "card_error",
            Some("card_declined"),
            "Your card was declined.",
        )],
    );
    mock.on(
        "POST /invoices/in_pay_fail/void",
        vec![reply(200, json!({"id": "in_pay_fail", "status": "void"}))],
    );

    mock.customer_holds("cus_ai", &["pm_ai"]);
    let charge = InvoiceCharge {
        customer_id: "cus_ai",
        item_text: "AI Balance Recharge",
        amount_in_usd: 25.0,
    };
    stripe.generate_invoice_and_charge_customer(charge).await?;
    let calls: Vec<Call> = mock
        .take_calls()
        .into_iter()
        .filter(|call| call.method == "POST")
        .collect();
    assert_eq!(calls.len(), 4);
    assert_makes_a_prepaid_invoice(&calls[0], "cus_ai")?;
    assert_eq!(
        calls[1].form(),
        pairs(&[
            ("invoice", "in_ok"),
            ("amount", "2500"),
            ("description", "AI Balance Recharge"),
            ("customer", "cus_ai"),
            ("discountable", "false"),
        ])
    );
    assert_eq!(calls[2].path, "/invoices/in_ok/finalize");
    assert_eq!(calls[2].form(), pairs(&[("auto_advance", "false")]));
    assert_eq!(calls[3].path, "/invoices/in_ok/pay");
    assert_eq!(calls[3].form(), pairs(&[("payment_method", "pm_ai")]));

    // 2. Missing invoice id -> INVOICE_NOT_GENERATED.
    assert_eq!(
        stripe.generate_invoice_and_charge_customer(charge).await,
        Err(BillingError::Api(INVOICE_NOT_GENERATED.to_string()))
    );
    mock.take_calls();

    // 3. Unexpected discount on open invoice -> voided + UNEXPECTED_INVOICE_DISCOUNT.
    assert_eq!(
        stripe.generate_invoice_and_charge_customer(charge).await,
        Err(BillingError::Api(UNEXPECTED_INVOICE_DISCOUNT.to_string()))
    );
    let routes = mock.take_calls();
    assert_eq!(
        routes.last().map(|c| c.path.as_str()),
        Some("/invoices/in_disc_open/void")
    );

    // 4. Unexpected discount on already-paid invoice -> not voided + UNEXPECTED_INVOICE_DISCOUNT.
    assert_eq!(
        stripe.generate_invoice_and_charge_customer(charge).await,
        Err(BillingError::Api(UNEXPECTED_INVOICE_DISCOUNT.to_string()))
    );
    let routes = mock.take_calls();
    assert_eq!(
        routes.last().map(|c| c.path.as_str()),
        Some("/invoices/in_disc_paid/finalize")
    );

    // 5. Payment failure -> invoice voided and card error returned.
    assert_eq!(
        stripe.generate_invoice_and_charge_customer(charge).await,
        Err(BillingError::StripeApi {
            status: 402,
            message: "Your card was declined.".to_string(),
        })
    );
    let routes = mock.take_calls();
    assert_eq!(
        routes.last().map(|c| c.path.as_str()),
        Some("/invoices/in_pay_fail/void")
    );
    Ok(())
}

#[tokio::test]
async fn prepaid_invoice_paid_by_customer_credit_balance_skips_pay_and_void() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    mock.on(
        "POST /invoices",
        vec![
            reply(200, json!({"id": "in_credit_full"})),
            reply(200, json!({"id": "in_credit_full_trait"})),
            reply(200, json!({"id": "in_credit_partial_ok"})),
            reply(200, json!({"id": "in_credit_partial_fail"})),
            reply(200, json!({"id": "in_credit_discounted"})),
            reply(200, json!({"id": "in_uncollectible"})),
        ],
    );
    mock.on(
        "POST /invoiceitems",
        vec![
            reply(200, json!({"id": "ii_1"})),
            reply(200, json!({"id": "ii_2"})),
            reply(200, json!({"id": "ii_3"})),
            reply(200, json!({"id": "ii_4"})),
            reply(200, json!({"id": "ii_5"})),
            reply(200, json!({"id": "ii_6"})),
        ],
    );

    // 1 & 2. Customer credit balance covers the entire $20 recharge during finalization:
    //        Stripe applies -$20 from customer balance, sets amount_due=0 and status="paid".
    //        Queue Stripe's real non-open-invoice refusals on /pay and /void as tripwires.
    for id in ["in_credit_full", "in_credit_full_trait"] {
        mock.on(
            &format!("POST /invoices/{id}/finalize"),
            vec![reply(
                200,
                json!({
                    "id": id,
                    "status": "paid",
                    "paid": true,
                    "subtotal": 2000,
                    "total": 2000,
                    "starting_balance": -42991,
                    "ending_balance": -40991,
                    "amount_due": 0,
                    "amount_paid": 0,
                    "amount_remaining": 0,
                    "total_discount_amounts": []
                }),
            )],
        );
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

    // 3. Partial customer credit balance ($5 credit on a $20 recharge) leaves status="open"
    //    with amount_remaining=1500, so /pay must still be called to charge the remainder.
    mock.on(
        "POST /invoices/in_credit_partial_ok/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_credit_partial_ok",
                "status": "open",
                "subtotal": 2000,
                "total": 2000,
                "starting_balance": -500,
                "ending_balance": 0,
                "amount_due": 1500,
                "amount_remaining": 1500,
                "total_discount_amounts": []
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_credit_partial_ok/pay",
        vec![reply(
            200,
            json!({"id": "in_credit_partial_ok", "status": "paid"}),
        )],
    );

    // 4. Partial customer credit balance whose remaining card charge declines must void
    //    the open invoice (which restores the applied customer credit balance in Stripe).
    mock.on(
        "POST /invoices/in_credit_partial_fail/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_credit_partial_fail",
                "status": "open",
                "subtotal": 2000,
                "total": 2000,
                "starting_balance": -500,
                "ending_balance": 0,
                "amount_due": 1500,
                "amount_remaining": 1500,
                "total_discount_amounts": []
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_credit_partial_fail/pay",
        vec![refusal(
            402,
            "card_error",
            Some("card_declined"),
            "Your card was declined.",
        )],
    );
    mock.on(
        "POST /invoices/in_credit_partial_fail/void",
        vec![reply(
            200,
            json!({"id": "in_credit_partial_fail", "status": "void"}),
        )],
    );

    // 5. Unexpected discount that finalizes as status="paid" must STILL be refused (#11862).
    mock.on(
        "POST /invoices/in_credit_discounted/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_credit_discounted",
                "status": "paid",
                "total_discount_amounts": [{"amount": 2000}]
            }),
        )],
    );

    // 6. Unexpected non-open, non-paid status (e.g. uncollectible) must NOT be treated as paid.
    mock.on(
        "POST /invoices/in_uncollectible/finalize",
        vec![reply(
            200,
            json!({
                "id": "in_uncollectible",
                "status": "uncollectible",
                "total_discount_amounts": []
            }),
        )],
    );
    mock.on(
        "POST /invoices/in_uncollectible/pay",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "You can only pass in open invoices. This invoice isn't open.",
        )],
    );
    mock.on(
        "POST /invoices/in_uncollectible/void",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "You can only pass in open invoices. This invoice isn't open.",
        )],
    );

    mock.customer_holds("cus_credit", &["pm_credit"]);
    let charge = InvoiceCharge {
        customer_id: "cus_credit",
        item_text: "SMS or Call Balance Recharge",
        amount_in_usd: 20.0,
    };

    // 1. Direct create_and_pay_prepaid_invoice succeeds without calling /pay or /void.
    let paid_id = stripe.create_and_pay_prepaid_invoice(charge).await?;
    assert_eq!(paid_id, "in_credit_full");
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(Call::route).collect::<Vec<_>>(),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_credit_full/finalize",
        ]
    );
    assert_makes_a_prepaid_invoice(&calls[0], "cus_credit")?;
    assert_eq!(
        calls[1].form(),
        pairs(&[
            ("invoice", "in_credit_full"),
            ("amount", "2000"),
            ("description", "SMS or Call Balance Recharge"),
            ("customer", "cus_credit"),
            ("discountable", "false"),
        ])
    );

    // 2. BillingProvider::generate_invoice_and_charge_customer also succeeds without /pay or /void.
    stripe.generate_invoice_and_charge_customer(charge).await?;
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(Call::route).collect::<Vec<_>>(),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_credit_full_trait/finalize",
        ]
    );

    // 3. Partial credit balance calls /pay for the remaining balance and succeeds.
    let partial_id = stripe.create_and_pay_prepaid_invoice(charge).await?;
    assert_eq!(partial_id, "in_credit_partial_ok");
    assert_eq!(
        written(&mock.take_calls()),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_credit_partial_ok/finalize",
            "POST /invoices/in_credit_partial_ok/pay",
        ]
    );

    // 4. Partial credit balance with declined card voids the open invoice and returns card error.
    assert_eq!(
        stripe.create_and_pay_prepaid_invoice(charge).await,
        Err(BillingError::StripeApi {
            status: 402,
            message: "Your card was declined.".to_string(),
        })
    );
    assert_eq!(
        written(&mock.take_calls()),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_credit_partial_fail/finalize",
            "POST /invoices/in_credit_partial_fail/pay",
            "POST /invoices/in_credit_partial_fail/void",
        ]
    );

    // 5. Unexpected discount on paid invoice is still refused and never paid or voided.
    assert_eq!(
        stripe.create_and_pay_prepaid_invoice(charge).await,
        Err(BillingError::Api(UNEXPECTED_INVOICE_DISCOUNT.to_string()))
    );
    let calls = mock.take_calls();
    assert_eq!(
        calls.iter().map(Call::route).collect::<Vec<_>>(),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_credit_discounted/finalize",
        ]
    );

    // 6. Uncollectible invoice is not treated as paid.
    assert_eq!(
        stripe.create_and_pay_prepaid_invoice(charge).await,
        Err(BillingError::StripeApi {
            status: 400,
            message: "You can only pass in open invoices. This invoice isn't open.".to_string(),
        })
    );
    assert_eq!(
        written(&mock.take_calls()),
        vec![
            "POST /invoices",
            "POST /invoiceitems",
            "POST /invoices/in_uncollectible/finalize",
            "POST /invoices/in_uncollectible/pay",
            "POST /invoices/in_uncollectible/void",
        ]
    );

    Ok(())
}

/// Nobody is there to be asked for another card while a balance is recharged, so the next one
/// pays when the default is declined, three at most (#17139).
#[tokio::test]
async fn a_recharge_goes_on_to_the_next_card_when_one_is_declined() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;
    let declined = |message: &str| refusal(402, "card_error", Some("card_declined"), message);
    let paid = || reply(200, json!({"id": "in_1", "status": "paid"}));
    let coded = |code: &str, message: &str| refusal(402, "card_error", Some(code), message);

    struct Case<'a> {
        what: &'a str,
        cards: &'a [&'a str],
        answers: Vec<Reply>,
        /// The cards the invoice is paid with, in order.
        tried: &'a [&'a str],
        /// `None` once the invoice is paid.
        refused: Option<BillingError>,
    }
    let cases = [
        Case {
            what: "the default card pays",
            cards: &["pm_1", "pm_2"],
            answers: vec![paid()],
            tried: &["pm_1"],
            refused: None,
        },
        Case {
            what: "the second pays when the default is declined",
            cards: &["pm_1", "pm_2"],
            answers: vec![declined("Your card was declined."), paid()],
            tried: &["pm_1", "pm_2"],
            refused: None,
        },
        Case {
            what: "the third pays when the first two are declined",
            cards: &["pm_1", "pm_2", "pm_3"],
            answers: vec![
                declined("Your card was declined."),
                coded("expired_card", "Your card has expired."),
                paid(),
            ],
            tried: &["pm_1", "pm_2", "pm_3"],
            refused: None,
        },
        Case {
            what: "a fourth is not tried",
            cards: &["pm_1", "pm_2", "pm_3", "pm_4"],
            answers: vec![
                declined("Your card was declined."),
                declined("Your card was declined."),
                coded("insufficient_funds", "Your card has insufficient funds."),
                paid(),
            ],
            tried: &["pm_1", "pm_2", "pm_3"],
            refused: Some(stripe_refused(402, "Your card has insufficient funds.")),
        },
        Case {
            what: "a card whose holder must confirm the payment is not followed by another",
            cards: &["pm_1", "pm_2"],
            answers: vec![
                coded(
                    "invoice_payment_intent_requires_action",
                    "This payment requires additional user action.",
                ),
                paid(),
            ],
            tried: &["pm_1"],
            refused: Some(stripe_refused(
                402,
                "This payment requires additional user action.",
            )),
        },
        Case {
            what: "a card its bank wants the holder for is, since nobody can be asked",
            cards: &["pm_1", "pm_2"],
            answers: vec![
                coded(
                    "authentication_required",
                    "Your card requires authentication.",
                ),
                paid(),
            ],
            tried: &["pm_1", "pm_2"],
            refused: None,
        },
        Case {
            what: "a refusal that is not about the payment method is the invoice's",
            cards: &["pm_1", "pm_2"],
            answers: vec![
                refusal(
                    400,
                    "invalid_request_error",
                    None,
                    "Invoice is already paid",
                ),
                paid(),
            ],
            tried: &["pm_1"],
            refused: Some(stripe_refused(400, "Invoice is already paid")),
        },
        Case {
            what: "a customer whose last card is gone",
            cards: &[],
            answers: Vec::new(),
            tried: &[],
            refused: Some(BillingError::BadData(
                NO_PAYMENT_METHODS_MESSAGE.to_string(),
            )),
        },
    ];

    for case in cases {
        let what = case.what;
        // The invoice a card paid stays; one that none paid is voided, or its own dunning
        // charges it later for a balance nobody was given.
        mock.on("POST /invoices", vec![reply(200, json!({"id": "in_1"}))]);
        mock.on(
            "POST /invoiceitems",
            vec![reply(200, json!({"id": "ii_1"}))],
        );
        mock.on(
            "POST /invoices/in_1/finalize",
            vec![reply(200, json!({"id": "in_1", "status": "open"}))],
        );
        mock.reset("POST /invoices/in_1/pay", case.answers);
        mock.customer_holds("cus_1", case.cards);

        let charged = stripe
            .create_and_pay_prepaid_invoice(InvoiceCharge {
                customer_id: "cus_1",
                item_text: "SMS or Call Balance Recharge",
                amount_in_usd: 25.0,
            })
            .await;

        let calls = mock.take_calls();
        let tried: Vec<(String, String)> = calls
            .iter()
            .filter(|call| call.path == "/invoices/in_1/pay")
            .flat_map(Call::form)
            .collect();
        let expected: Vec<(&str, &str)> = case
            .tried
            .iter()
            .map(|card| ("payment_method", *card))
            .collect();
        assert_eq!(tried, pairs(&expected), "{what}");
        let voided = calls
            .iter()
            .filter(|call| call.path == "/invoices/in_1/void")
            .count();
        match case.refused {
            None => {
                assert_eq!(charged, Ok("in_1".to_string()), "{what}");
                assert_eq!(voided, 0, "{what}");
            }
            Some(refusal) => {
                assert_eq!(charged, Err(refusal), "{what}");
                assert_eq!(voided, 1, "{what}");
            }
        }
    }

    // An invoice Stripe does not void either: whoever asked reads why the card did not pay.
    mock.on("POST /invoices", vec![reply(200, json!({"id": "in_2"}))]);
    mock.on(
        "POST /invoiceitems",
        vec![reply(200, json!({"id": "ii_2"}))],
    );
    mock.on(
        "POST /invoices/in_2/finalize",
        vec![reply(200, json!({"id": "in_2", "status": "open"}))],
    );
    mock.on(
        "POST /invoices/in_2/pay",
        vec![declined("Your card was declined.")],
    );
    mock.on(
        "POST /invoices/in_2/void",
        vec![refusal(
            400,
            "invalid_request_error",
            None,
            "You can only void open invoices.",
        )],
    );
    mock.customer_holds("cus_1", &["pm_1"]);
    assert_eq!(
        stripe
            .create_and_pay_prepaid_invoice(InvoiceCharge {
                customer_id: "cus_1",
                item_text: "SMS or Call Balance Recharge",
                amount_in_usd: 25.0,
            })
            .await,
        Err(stripe_refused(402, "Your card was declined."))
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_change_replacement_key_differs_across_target_plans_and_seats() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    let growth =
        SubscriptionPlan::from_env_value("Growth,price_growth_m,price_growth_y,22,220,2,14");
    let scale = SubscriptionPlan::from_env_value("Scale,price_scale_m,price_scale_y,99,990,3,14");
    let canceled = json!({
        "id": "sub_old",
        "customer": "cus_1",
        "status": "canceled",
        "items": { "data": [{ "id": "si_old", "price": { "id": "price_growth_m" }, "quantity": 1 }] }
    });
    let metered_active = json!({
        "id": "sub_m_old",
        "customer": "cus_1",
        "status": "active",
        "items": { "data": [{ "id": "si_m_old", "price": { "id": "price_logs" } }] }
    });

    let mut keys = Vec::new();
    for (plan, qty) in [(&growth, 1_u64), (&growth, 1), (&scale, 1), (&scale, 2)] {
        mock.reset(
            "GET /subscriptions/sub_old",
            vec![reply(200, canceled.clone())],
        );
        mock.reset(
            "GET /subscriptions/sub_m_old",
            vec![reply(200, metered_active.clone())],
        );
        mock.reset("GET /subscriptions", vec![list(json!([]), false)]);
        mock.reset(
            "POST /subscriptions",
            vec![reply(200, json!({"id": "sub_new"}))],
        );
        let outcome = stripe
            .change_plan_full(ChangePlanRequest {
                project_id: "proj_1",
                subscription_id: "sub_old",
                metered_subscription_id: Some("sub_m_old"),
                server_metered_plans: &[],
                new_plan: plan,
                quantity: qty,
                is_yearly: false,
                end_trial_at: None,
                require_payment_method: false,
            })
            .await?;
        assert_eq!(outcome.subscription_id, "sub_new");
        let calls = mock.take_calls();
        let post = calls
            .iter()
            .find(|c| c.route() == "POST /subscriptions")
            .ok_or("missing POST /subscriptions")?;
        let key = post
            .header("idempotency-key")
            .ok_or("missing idempotency-key")?
            .to_string();
        assert!(key.starts_with("replace-sub_old-"), "{key}");
        keys.push(key);
    }
    assert_eq!(keys[0], keys[1], "same plan and quantity share a key");
    assert_ne!(
        keys[0], keys[2],
        "different target plan gets a distinct key"
    );
    assert_ne!(keys[2], keys[3], "different seat count gets a distinct key");
    Ok(())
}

#[tokio::test]
async fn subscribe_to_metered_plan_cancels_the_new_subscription_when_initial_report_fails(
) -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    mock.on(
        "POST /subscriptions",
        vec![reply(200, json!({"id": "sub_m_leaked"}))],
    );
    mock.on(
        "DELETE /subscriptions/sub_m_leaked",
        vec![reply(
            200,
            json!({"id": "sub_m_leaked", "status": "canceled"}),
        )],
    );

    let failing: Arc<dyn ServerMeteredPlan> = Arc::new(Plan {
        price: MeteredPlanPrice {
            product_type: ProductType::Logs,
            price_id: Some("price_logs".to_string()),
        },
        reports: Arc::new(Mutex::new(Vec::new())),
        fail: true,
    });
    let err = stripe
        .subscribe_to_metered_plan(SubscribeToMeteredPlan {
            project_id: "proj_1",
            customer_id: "cus_1",
            server_metered_plans: &[failing],
            trial_date: None,
            default_payment_method_id: None,
            promo_code: None,
            metadata: &[],
        })
        .await;
    assert_eq!(
        err,
        Err(BillingError::PaymentRequired(
            "Add a payment method.".into()
        ))
    );
    assert!(mock
        .routes()
        .iter()
        .any(|r| r == "DELETE /subscriptions/sub_m_leaked"));
    Ok(())
}

#[tokio::test]
async fn get_payment_methods_and_get_invoices_paginate_across_multiple_pages() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    let card1 = json!({"id": "pm_1", "card": {"brand": "visa", "last4": "4242"}});
    let card2 = json!({"id": "pm_2", "card": {"brand": "mastercard", "last4": "1111"}});
    mock.on(
        "GET /payment_methods",
        vec![
            reply(200, json!({"data": [card1], "has_more": true})),
            reply(200, json!({"data": [card2], "has_more": false})),
            list(json!([]), false),
            list(json!([]), false),
            list(json!([]), false),
        ],
    );
    mock.on(
        "GET /customers/cus_1",
        vec![reply(
            200,
            json!({"id": "cus_1", "invoice_settings": {"default_payment_method": "pm_2"}}),
        )],
    );

    let methods = stripe.get_payment_methods("cus_1").await?;
    assert_eq!(methods.len(), 2);
    assert_eq!(methods[0].id, "pm_2");
    assert!(methods[0].is_default);
    assert_eq!(methods[1].id, "pm_1");

    let pm_calls = mock.take_calls();
    let card_queries: Vec<&str> = pm_calls
        .iter()
        .filter(|c| c.path == "/payment_methods" && c.query.contains("type=card"))
        .map(|c| c.query.as_str())
        .collect();
    assert_eq!(card_queries.len(), 2);
    assert!(card_queries[0].contains("limit=100"), "{}", card_queries[0]);
    assert!(
        card_queries[1].contains("starting_after=pm_1"),
        "{}",
        card_queries[1]
    );

    let inv_newer = json!({
        "id": "in_2",
        "customer": "cus_1",
        "amount_due": 2000,
        "currency": "usd",
        "status": "paid",
        "created": 1_700_002_000_i64
    });
    let inv_older = json!({
        "id": "in_1",
        "customer": "cus_1",
        "amount_due": 1000,
        "currency": "usd",
        "status": "open",
        "created": 1_700_001_000_i64
    });
    mock.on(
        "GET /invoices",
        vec![
            reply(200, json!({"data": [inv_newer], "has_more": true})),
            reply(200, json!({"data": [inv_older], "has_more": false})),
        ],
    );
    let invoices = stripe.get_invoices("cus_1").await?;
    assert_eq!(invoices.len(), 2);
    assert_eq!(invoices[0].id, "in_1");
    assert_eq!(invoices[1].id, "in_2");
    let inv_calls = mock.take_calls();
    assert!(
        inv_calls[1].query.contains("starting_after=in_2"),
        "{}",
        inv_calls[1].query
    );
    Ok(())
}

#[tokio::test]
async fn delete_payment_method_refuses_when_zero_methods_remain() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    mock.on(
        "GET /payment_methods/pm_1",
        vec![reply(200, json!({"id": "pm_1", "customer": "cus_1"}))],
    );
    mock.on("GET /payment_methods", always(4, list(json!([]), false)));
    mock.on(
        "GET /customers/cus_1",
        vec![reply(200, json!({"id": "cus_1", "invoice_settings": {}}))],
    );
    let err = stripe.delete_payment_method("cus_1", "pm_1").await;
    assert_eq!(
        err,
        Err(BillingError::BadData(
            MIN_REQUIRED_PAYMENT_METHOD_NOT_MET.to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn update_customer_business_details_clears_line2_and_country() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    mock.on(
        "POST /customers/cus_1",
        vec![
            reply(200, json!({"id": "cus_1"})),
            reply(200, json!({"id": "cus_1"})),
        ],
    );
    stripe
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_1",
            business_details: "Acme Inc",
            country_code: Some("US"),
            finance_accounting_email: None,
            send_invoices_by_email: None,
        })
        .await?;
    stripe
        .update_customer_business_details(CustomerBusinessDetails {
            customer_id: "cus_1",
            business_details: "",
            country_code: None,
            finance_accounting_email: None,
            send_invoices_by_email: None,
        })
        .await?;

    let calls = mock.take_calls();
    assert_eq!(calls.len(), 2);
    let one_line = calls[0].form();
    assert!(
        one_line.contains(&("address[line1]".to_string(), "Acme Inc".to_string())),
        "{one_line:?}"
    );
    assert!(
        one_line.contains(&("address[line2]".to_string(), String::new())),
        "{one_line:?}"
    );
    let cleared = calls[1].form();
    assert!(
        cleared.contains(&("address[line1]".to_string(), String::new())),
        "{cleared:?}"
    );
    assert!(
        cleared.contains(&("address[line2]".to_string(), String::new())),
        "{cleared:?}"
    );
    assert!(
        cleared.contains(&("address[country]".to_string(), String::new())),
        "{cleared:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_coupon_delete_ignores_missing_and_surfaces_other_errors() -> TestResult {
    let mock = MockStripe::default();
    let stripe = provider(&mock).await?;

    mock.on(
        "DELETE /coupons/cpn_ok",
        vec![reply(200, json!({ "id": "cpn_ok", "deleted": true }))],
    );
    mock.on(
        "DELETE /coupons/cpn_404",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "No such coupon",
        )],
    );
    mock.on(
        "DELETE /coupons/cpn_missing_code",
        vec![refusal(
            400,
            "invalid_request_error",
            Some("resource_missing"),
            "No such coupon",
        )],
    );
    mock.on(
        "DELETE /coupons/cpn_err",
        always(5, refusal(500, "api_error", None, "Stripe down")),
    );

    stripe.delete_coupon("cpn_ok").await?;
    stripe.delete_coupon("cpn_404").await?;
    stripe.delete_coupon("cpn_missing_code").await?;
    let err = stripe.delete_coupon("cpn_err").await;
    assert!(err.is_err(), "expected 500 error to propagate");
    Ok(())
}
