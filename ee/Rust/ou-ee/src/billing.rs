//! Stripe billing provider, raw-body constant-time HMAC-SHA256 webhook verification,
//! metered usage reporting, retry ladders, billing HTTP routes, and worker job catalog (`#13753`).

use crate::stripe_api::StripeApi;
use async_trait::async_trait;
use aws_lc_rs::hmac;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_domain_core::saas_analytics::PaidInvoiceInfo;
use ou_http_kit::trusting_process_roots;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

pub use crate::pg_billing::*;
pub use crate::stripe_api::{
    PAYMENT_READ_MAX_RETRIES, PAYMENT_READ_MAX_RETRY_DELAY_MS, STRIPE_NETWORK_RETRY_DELAY_MS,
};
pub use crate::stripe_calls::{
    StripeInvoiceEmailDetails, NO_PAYMENT_METHODS_MESSAGE, PAYMENT_METHOD_TYPES,
};
/// The billing provider's contract and its types are the Community
/// Edition's (`ou-billing`, Node's `Common/Server/Types/Billing`), which core
/// code calls; [`StripeBillingProvider`] is the Enterprise Edition's
/// implementation of it.
pub use ou_billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, BillingSubscription,
    ChangePlanOutcome, ChangePlanRequest, CustomerBusinessDetails, ExtendTrialRequest, Invoice,
    InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, LiveUsageAuthorization,
    MarketplaceBalanceRecharge, MarketplaceBalanceType, MeteredPaymentCheck, MeteredPlanPrice,
    MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentIntentState, PaymentMethod,
    PlanSubscription, ProductType, ResellerCouponRequest, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionPlan, SubscriptionPlans, SubscriptionStatus,
    SubscriptionStatusEntry, SubscriptionStatusPage,
};

/// Pinned Stripe API version (`Stripe-Version` header).
pub const PINNED_STRIPE_VERSION: &str = "2022-08-01";

/// HTTP request timeout for Stripe API calls (`20` seconds).
pub const STRIPE_HTTP_TIMEOUT: Duration = Duration::from_secs(20);

/// Maximum network retries for mutating Stripe calls (with per-attempt idempotency key).
pub const STRIPE_MAX_NETWORK_RETRIES: usize = 2;

/// Maximum 429 rate-limit retries on Stripe reads (`4` retries, max wait `8s`).
pub const STRIPE_READ_429_MAX_RETRIES: usize = 4;

/// Maximum backoff wait on 429 rate-limit retries (`8` seconds).
pub const STRIPE_READ_429_MAX_WAIT: Duration = Duration::from_secs(8);

/// Retry backoff ladder for subscription cancellation calls (`[1s, 3s]`).
pub const STRIPE_CANCEL_RETRY_DELAYS: &[Duration] =
    &[Duration::from_secs(1), Duration::from_secs(3)];

/// Maximum allowed trial extension length (`730` days).
pub const MAX_TRIAL_LENGTH_IN_DAYS: u32 = 730;

/// Stripe webhook timestamp replay tolerance (`300` seconds = 5 minutes).
pub const STRIPE_WEBHOOK_TOLERANCE_SECS: i64 = 300;

/// Footer printed on every customer's Stripe PDF invoices, so metered telemetry line
/// items read clearly (`StripeBillingProvider.ts`).
pub const DEFAULT_STRIPE_INVOICE_FOOTER: &str = "Telemetry ingest is billed in $0.01 units based on GB ingested and retention days (pro-rated from $0.10/GB for 15-day retention, 7-day minimum). View daily usage by service or host and set daily ingestion caps in Project Settings > Telemetry & APM > Usage.";

/// Retired flat-rate (licensed) Profiles Ingest prices, from before Profiles moved to
/// metered prices; stripped without proration (`StripeBillingProvider.ts`).
pub const RETIRED_LICENSED_METERED_PRICE_IDS: &[&str] = &[
    "price_1TGwTDANuQdJ93r7s0jKRxaT", // Live Profiles Ingest (licensed)
    "price_1TGwUpANuQdJ93r7b9qxa5Se", // Test Profiles Ingest (licensed)
];

/// Who reads the project's Stripe customer balance: Project Owner, Manage Billing and the
/// three billing roles (`PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS`, `ProjectBilling.ts`).
pub const PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ManageProjectBilling",
    "BillingAdmin",
    "BillingMember",
    "BillingViewer",
];

// ============================================================================
// Constant-Time Raw-Body Stripe Webhook Signature Verification
// ============================================================================

/// Verifies a Stripe `stripe-signature` header (`t=<ts>,v1=<hex>[,v1=<hex>...]`)
/// against `raw_body` and `webhook_secret` in constant time, refusing a timestamp
/// more than 5 minutes old (stripe-node's `webhooks.constructEvent`).
pub fn verify_stripe_webhook_signature(
    raw_body: &[u8],
    sig_header: &str,
    webhook_secret: &str,
    now_unix_secs: i64,
) -> Result<i64, BillingError> {
    if webhook_secret.trim().is_empty() {
        return Err(BillingError::InvalidWebhookSignature(
            "webhook secret is not configured".to_string(),
        ));
    }
    let mut timestamp: Option<i64> = None;
    let mut v1_sigs: Vec<&str> = Vec::new();
    for part in sig_header.split(',') {
        let trimmed = part.trim();
        if let Some((k, v)) = trimmed.split_once('=') {
            match k.trim() {
                "t" => {
                    timestamp = v.trim().parse::<i64>().ok();
                }
                "v1" if !v.trim().is_empty() => {
                    v1_sigs.push(v.trim());
                }
                _ => {}
            }
        }
    }
    let ts = timestamp.ok_or_else(|| {
        BillingError::InvalidWebhookSignature("missing timestamp in stripe-signature".to_string())
    })?;
    if v1_sigs.is_empty() {
        return Err(BillingError::InvalidWebhookSignature(
            "missing v1 signature in stripe-signature".to_string(),
        ));
    }
    // stripe-node's rule (`timestampAge > tolerance`): only a timestamp too old
    // is refused, so Stripe's clock running ahead of ours loses no webhook.
    if now_unix_secs.saturating_sub(ts) > STRIPE_WEBHOOK_TOLERANCE_SECS {
        return Err(BillingError::InvalidWebhookSignature(
            "webhook timestamp outside 5-minute tolerance".to_string(),
        ));
    }

    let expected = stripe_v1_signature(raw_body, webhook_secret, ts);
    let matches = v1_sigs.into_iter().any(|candidate_hex| {
        hex::decode(candidate_hex).is_ok_and(|decoded| {
            decoded.len() == expected.as_ref().len() && bool::from(decoded.ct_eq(expected.as_ref()))
        })
    });
    if matches {
        Ok(ts)
    } else {
        Err(BillingError::InvalidWebhookSignature(
            "no matching v1 signature".to_string(),
        ))
    }
}

/// Stripe's `v1` scheme: HMAC-SHA256 of `"{timestamp}.{raw_body}"` under the
/// endpoint's signing secret (HMAC takes a key of any length, so this cannot fail).
fn stripe_v1_signature(raw_body: &[u8], webhook_secret: &str, timestamp: i64) -> hmac::Tag {
    let key = hmac::Key::new(hmac::HMAC_SHA256, webhook_secret.as_bytes());
    let mut context = hmac::Context::with_key(&key);
    context.update(timestamp.to_string().as_bytes());
    context.update(b".");
    context.update(raw_body);
    context.sign()
}

/// Computes a valid Stripe `stripe-signature` header value (useful for webhook testing).
pub fn sign_stripe_webhook_payload(
    raw_body: &[u8],
    webhook_secret: &str,
    timestamp: i64,
) -> Result<String, BillingError> {
    let sig_hex = hex::encode(stripe_v1_signature(raw_body, webhook_secret, timestamp));
    Ok(format!("t={timestamp},v1={sig_hex}"))
}

// ============================================================================
// BillingProvider Trait & Concrete StripeBillingProvider
// ============================================================================

/// Parsed Stripe webhook event dispatched to billing hooks.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StripeWebhookEvent {
    /// Event ID (`evt_...`).
    pub id: String,
    /// Event type (e.g. `payment_method.attached`, `customer.subscription.updated`).
    #[serde(rename = "type")]
    pub event_type: String,
    /// Raw event payload object.
    #[serde(default)]
    pub data: serde_json::Value,
}

/// Real HTTP Stripe Billing client with pinned `Stripe-Version: 2022-08-01`,
/// 20s timeout, network retries, 429 retry ladder, and cancel retries.
#[derive(Clone)]
pub struct StripeBillingProvider {
    api_base: String,
    secret_key: String,
    client: reqwest::Client,
    retry_scale_ms: u64,
}

/// Never prints the Stripe secret key: a client written to a log must not carry it there.
impl fmt::Debug for StripeBillingProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StripeBillingProvider")
            .field("api_base", &self.api_base)
            .field("retry_scale_ms", &self.retry_scale_ms)
            .finish_non_exhaustive()
    }
}

impl StripeBillingProvider {
    /// Creates a new `StripeBillingProvider` (defaults to `https://api.stripe.com/v1`).
    pub fn new(
        secret_key: impl Into<String>,
        api_base: Option<String>,
    ) -> Result<Self, BillingError> {
        let client = trusting_process_roots(reqwest::Client::builder())
            .timeout(STRIPE_HTTP_TIMEOUT)
            .build()
            .map_err(stripe_transport_error)?;
        Ok(Self {
            api_base: api_base.unwrap_or_else(|| "https://api.stripe.com/v1".to_string()),
            secret_key: secret_key.into(),
            client,
            retry_scale_ms: 1000,
        })
    }

    /// Overrides backoff unit duration (in ms) for deterministic fast tests without altering retry counts.
    pub fn with_retry_scale_ms(mut self, scale_ms: u64) -> Self {
        self.retry_scale_ms = scale_ms;
        self
    }

    /// Reads full Stripe invoice metadata for composing an `Invoice.hbs` email.
    pub async fn get_invoice_email_details(
        &self,
        invoice_id: &str,
    ) -> Result<StripeInvoiceEmailDetails, BillingError> {
        self.api().get_invoice_email_details(invoice_id).await
    }

    /// Creates, finalizes, and pays a prepaid Stripe invoice, returning its Stripe invoice ID.
    ///
    /// The customer's default payment method is charged first, and when it is declined the next
    /// one, three at most: nobody is there to be asked for another card, and a balance that stays
    /// empty pages nobody. An invoice none of them pays is voided.
    ///
    /// When Stripe settles the invoice during finalization (for example, from a customer credit
    /// balance) with no unexpected discount applied, the invoice is already `paid` and no
    /// separate `/invoices/{id}/pay` call is made.
    pub async fn create_and_pay_prepaid_invoice(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<String, BillingError> {
        let finalized = self
            .api()
            .create_and_finalize_prepaid_invoice(charge)
            .await?;
        if finalized.is_paid {
            return Ok(finalized.id);
        }
        let paid = self
            .api()
            .pay_invoice_with_options(charge.customer_id, &finalized.id, false)
            .await;
        if let Err(err) = paid {
            if let Err(error) = self.api().void_invoice(&finalized.id).await {
                tracing::error!(%error, "Could not void invoice {}, which no payment method paid.", finalized.id);
            }
            return Err(err);
        }
        Ok(finalized.id)
    }

    /// Lists paid invoices for `customer_id`, newest first (up to 20 pages of 100,
    /// matching `BillingMarketingEvents.visitPaidInvoices`).
    pub async fn list_paid_invoices(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaidInvoiceInfo>, BillingError> {
        let mut out = Vec::new();
        let mut starting_after: Option<String> = None;
        for _ in 0..20 {
            let path = {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                query.append_pair("customer", customer_id);
                query.append_pair("status", "paid");
                query.append_pair("limit", "100");
                if let Some(cursor) = starting_after.as_deref() {
                    query.append_pair("starting_after", cursor);
                }
                format!("/invoices?{}", query.finish())
            };
            let body = self.get_with_429_retry(&path).await?;
            let items = body["data"].as_array().cloned().unwrap_or_default();
            let last_id = items
                .last()
                .and_then(|item| item["id"].as_str())
                .map(ToString::to_string);
            for item in items {
                let id = item["id"].as_str().unwrap_or_default().to_string();
                let amount_paid = item["amount_paid"].as_i64().unwrap_or(0);
                let currency = item["currency"]
                    .as_str()
                    .unwrap_or("usd")
                    .to_ascii_lowercase();
                let paid_at = item["status_transitions"]["paid_at"]
                    .as_i64()
                    .or_else(|| item["created"].as_i64())
                    .unwrap_or(0);
                out.push(PaidInvoiceInfo {
                    id,
                    amount_paid,
                    currency,
                    paid_at,
                });
            }
            if !body["has_more"].as_bool().unwrap_or(false) || last_id.is_none() {
                break;
            }
            starting_after = last_id;
        }
        Ok(out)
    }

    /// Returns whether another subscription for `customer_id` carries
    /// `metadata.replacedSubscriptionId == subscription_id` (`BillingMarketingEvents.wasReplaced`).
    pub async fn was_subscription_replaced(
        &self,
        customer_id: &str,
        subscription_id: &str,
    ) -> Result<bool, BillingError> {
        let mut starting_after: Option<String> = None;
        for _ in 0..20 {
            let path = {
                let mut query = url::form_urlencoded::Serializer::new(String::new());
                query.append_pair("customer", customer_id);
                query.append_pair("status", "all");
                query.append_pair("limit", "100");
                if let Some(cursor) = starting_after.as_deref() {
                    query.append_pair("starting_after", cursor);
                }
                format!("/subscriptions?{}", query.finish())
            };
            let body = self.get_with_429_retry(&path).await?;
            let items = body["data"].as_array().cloned().unwrap_or_default();
            let last_id = items
                .last()
                .and_then(|item| item["id"].as_str())
                .map(ToString::to_string);
            if items.iter().any(|other| {
                other["id"].as_str() != Some(subscription_id)
                    && other["metadata"]["replacedSubscriptionId"].as_str() == Some(subscription_id)
            }) {
                return Ok(true);
            }
            if !body["has_more"].as_bool().unwrap_or(false) || last_id.is_none() {
                break;
            }
            starting_after = last_id;
        }
        Ok(false)
    }

    /// Stripe, asked as Node's provider asks it ([`StripeApi`]).
    fn api(&self) -> StripeApi<'_> {
        StripeApi {
            client: &self.client,
            base: &self.api_base,
            key: &self.secret_key,
            retry_scale_ms: self.retry_scale_ms,
        }
    }

    async fn get_with_429_retry(&self, path: &str) -> Result<serde_json::Value, BillingError> {
        let url = format!("{}{path}", self.api_base);
        let mut attempt = 0;
        loop {
            let resp = self
                .client
                .get(&url)
                .bearer_auth(&self.secret_key)
                .header("Stripe-Version", PINNED_STRIPE_VERSION)
                .send()
                .await
                .map_err(stripe_transport_error)?;
            let status = resp.status();
            if status == StatusCode::TOO_MANY_REQUESTS && attempt < STRIPE_READ_429_MAX_RETRIES {
                let retry_after_secs = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(1 << attempt);
                let wait_ms = (retry_after_secs.saturating_mul(self.retry_scale_ms))
                    .min(STRIPE_READ_429_MAX_WAIT.as_millis() as u64);
                tokio::time::sleep(Duration::from_millis(wait_ms)).await;
                attempt += 1;
                continue;
            }
            let body_text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(BillingError::StripeApi {
                    status: status.as_u16(),
                    message: stripe_error_message(&body_text),
                });
            }
            return stripe_json(status, &body_text);
        }
    }

    async fn post_form_with_retries(
        &self,
        path: &str,
        form: &[(&str, String)],
    ) -> Result<serde_json::Value, BillingError> {
        let url = format!("{}{path}", self.api_base);
        let idempotency_key = format!("stripe-node-retry-{}", Uuid::new_v4());
        let mut attempt = 0;
        loop {
            let req = self
                .client
                .post(&url)
                .bearer_auth(&self.secret_key)
                .header("Stripe-Version", PINNED_STRIPE_VERSION)
                .header("Idempotency-Key", &idempotency_key)
                .form(form);
            // A 5xx or a transport failure is retried; any other refusal is final.
            let (err, retryable) = match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    let body_text = resp.text().await.unwrap_or_default();
                    if status.is_success() {
                        return stripe_json(status, &body_text);
                    }
                    // SCA invoice payment errors are mapped at once, never retried.
                    if let Some(requires_action) = stripe_requires_action(&body_text) {
                        return Err(requires_action);
                    }
                    let err = BillingError::StripeApi {
                        status: status.as_u16(),
                        message: stripe_error_message(&body_text),
                    };
                    (err, status.is_server_error())
                }
                Err(e) => (stripe_transport_error(e), true),
            };
            if !retryable || attempt >= STRIPE_MAX_NETWORK_RETRIES {
                return Err(err);
            }
            attempt += 1;
            tokio::time::sleep(Duration::from_millis(
                self.retry_scale_ms.saturating_mul(attempt as u64),
            ))
            .await;
        }
    }
}

/// A request that never got an HTTP answer from Stripe (status `0`).
fn stripe_transport_error(err: reqwest::Error) -> BillingError {
    BillingError::StripeApi {
        status: 0,
        message: err.to_string(),
    }
}

/// What a refusal from Stripe says went wrong, as stripe-node reads it into a
/// `StripeError`'s message: the `error.message` of Stripe's JSON, or "Invalid
/// JSON received from the Stripe API" for an answer that is not JSON. Never the
/// answer itself, which can hold a PaymentIntent's client secret
/// (`error.payment_intent.client_secret`) and ends up in logs.
fn stripe_error_message(body_text: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(body_text) {
        Ok(body) => body["error"]["message"]
            .as_str()
            .unwrap_or("Stripe gave no reason")
            .to_string(),
        Err(_) => "Invalid JSON received from the Stripe API".to_string(),
    }
}

/// A successful Stripe answer's JSON body.
fn stripe_json(status: StatusCode, body_text: &str) -> Result<serde_json::Value, BillingError> {
    serde_json::from_str(body_text).map_err(|e| BillingError::StripeApi {
        status: status.as_u16(),
        message: format!("invalid JSON: {e}"),
    })
}

/// The `RequiresAction` a Stripe refusal stands for, when the cardholder has to
/// authenticate (`invoice_payment_intent_requires_action`, `authentication_required`).
fn stripe_requires_action(body_text: &str) -> Option<BillingError> {
    let err_json: serde_json::Value = serde_json::from_str(body_text).ok()?;
    let code = err_json["error"]["code"].as_str()?;
    matches!(
        code,
        "invoice_payment_intent_requires_action" | "authentication_required"
    )
    .then(|| BillingError::RequiresAction {
        payment_intent_client_secret: err_json["error"]["payment_intent"]["client_secret"]
            .as_str()
            .map(ToString::to_string),
    })
}

#[async_trait]
impl BillingProvider for StripeBillingProvider {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        self.api().create_customer(customer).await
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        self.api().subscribe_to_plan(request).await
    }

    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        self.api().subscribe_to_metered_plan(request).await
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        self.api().is_promo_code_valid(promo_code).await
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        // Strip retired licensed metered price IDs without proration. Every item
        // sent gets an index of its own: `items[n][...]`, n counting the items.
        // Preserve `quantity` on the swapped plan item so Stripe never resets paid seats to 1 (#14483 #5).
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut idx = 0usize;
        let mut strips_retired = false;
        let mut replaced_primary = false;
        for item in current_items {
            if RETIRED_LICENSED_METERED_PRICE_IDS.contains(&item.price_id.as_str()) {
                fields.push((format!("items[{idx}][id]"), item.item_id.clone()));
                fields.push((format!("items[{idx}][deleted]"), "true".to_string()));
                idx += 1;
                strips_retired = true;
            } else if !replaced_primary {
                fields.push((format!("items[{idx}][id]"), item.item_id.clone()));
                fields.push((
                    format!("items[{idx}][price]"),
                    new_plan_price_id.to_string(),
                ));
                if let Some(qty) = item.quantity {
                    fields.push((format!("items[{idx}][quantity]"), qty.to_string()));
                }
                idx += 1;
                replaced_primary = true;
            }
        }
        if !replaced_primary {
            fields.push((
                format!("items[{idx}][price]"),
                new_plan_price_id.to_string(),
            ));
        }
        if strips_retired {
            fields.push(("proration_behavior".to_string(), "none".to_string()));
        }
        let form: Vec<(&str, String)> = fields
            .iter()
            .map(|(key, value)| (key.as_str(), value.clone()))
            .collect();
        let path = format!("/subscriptions/{subscription_id}");
        let val = self.post_form_with_retries(&path, &form).await?;
        Ok(parse_subscription_json(val))
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError> {
        self.api()
            .change_quantity(subscription_id, quantity, plan_price_id)
            .await
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        self.api()
            .add_or_update_metered_pricing(subscription_id, plan, quantity, options)
            .await
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        let path = format!("/invoices/{invoice_id}/pay");
        let val = self.post_form_with_retries(&path, &[]).await?;
        Ok(InvoicePaymentResult {
            invoice_id: val["id"].as_str().unwrap_or(invoice_id).to_string(),
            status: val["status"].as_str().unwrap_or("paid").to_string(),
        })
    }

    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        let clamped = trial_days.min(MAX_TRIAL_LENGTH_IN_DAYS) as i64;
        let trial_end = now_unix_secs.saturating_add(clamped.saturating_mul(86_400));
        let path = format!("/subscriptions/{subscription_id}");
        let form = [("trial_end", trial_end.to_string())];
        let _ = self.post_form_with_retries(&path, &form).await?;
        Ok(trial_end)
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        let url = format!("{}/subscriptions/{subscription_id}", self.api_base);
        let mut last_err = BillingError::StripeApi {
            status: 0,
            message: "cancel failed".to_string(),
        };
        for attempt in 0..=STRIPE_CANCEL_RETRY_DELAYS.len() {
            match self
                .client
                .delete(&url)
                .bearer_auth(&self.secret_key)
                .header("Stripe-Version", PINNED_STRIPE_VERSION)
                .send()
                .await
            {
                Ok(resp) if resp.status().is_success() => return Ok(()),
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    let body_text = resp.text().await.unwrap_or_default();
                    if is_subscription_already_gone(code, &body_text) {
                        return Ok(());
                    }
                    last_err = BillingError::StripeApi {
                        status: code,
                        message: stripe_error_message(&body_text),
                    };
                }
                Err(e) => {
                    last_err = BillingError::StripeApi {
                        status: 0,
                        message: e.to_string(),
                    };
                }
            }
            if let Some(&delay) = STRIPE_CANCEL_RETRY_DELAYS.get(attempt) {
                let scaled =
                    Duration::from_millis((delay.as_secs()).saturating_mul(self.retry_scale_ms));
                tokio::time::sleep(scaled).await;
            }
        }
        Err(last_err)
    }

    /// Ends a subscription now and settles it on one final invoice: the metered usage it
    /// has recorded and not yet invoiced, less a credit for the unused part of a period
    /// paid in advance (`cancelSubscriptionWithFinalInvoice`). For a project whose billing
    /// a cloud marketplace takes over: the card is charged for what it already owes, and
    /// nothing after. A subscription Stripe no longer has needs nothing.
    async fn cancel_subscription_with_final_invoice(
        &self,
        subscription_id: &str,
    ) -> Result<(), BillingError> {
        let url = format!(
            "{}/subscriptions/{subscription_id}?invoice_now=true&prorate=true",
            self.api_base
        );
        let response = self
            .client
            .delete(&url)
            .bearer_auth(&self.secret_key)
            .header("Stripe-Version", PINNED_STRIPE_VERSION)
            .send()
            .await
            .map_err(stripe_transport_error)?;
        let status = response.status().as_u16();
        let body_text = response.text().await.unwrap_or_default();
        if (200..300).contains(&status) || is_subscription_already_gone(status, &body_text) {
            return Ok(());
        }
        Err(BillingError::StripeApi {
            status,
            message: stripe_error_message(&body_text),
        })
    }

    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        let path = format!("/customers/{customer_id}");
        let val = self.get_with_429_retry(&path).await?;
        // A deleted customer is answered as one (`CUSTOMER_NOT_FOUND`).
        if val["deleted"].as_bool() == Some(true) {
            return Err(BillingError::InvalidInput(
                "Customer not found.".to_string(),
            ));
        }
        Ok(val["balance"].as_i64().unwrap_or(0))
    }

    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        self.api().get_subscription_items(subscription_id).await
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.api().get_subscription(subscription_id).await
    }

    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        self.api().get_subscription_status(subscription_id).await
    }

    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        self.api()
            .list_subscription_statuses(starting_after, limit)
            .await
    }

    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        self.api().get_payment_methods(customer_id).await
    }

    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.api().has_payment_methods(customer_id).await
    }

    async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        self.api().metered_billing_start(customer_id, now).await
    }

    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.api()
            .set_default_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.api()
            .make_payment_method_default(customer_id, payment_method_id)
            .await
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        self.api()
            .sync_subscription_payment_methods_with_customer_default(customer_id)
            .await
    }

    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.api()
            .delete_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError> {
        self.api().get_setup_intent_secret(customer_id).await
    }

    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        self.api().get_invoices(customer_id).await
    }

    async fn get_invoice(
        &self,
        _customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.api().get_invoice(invoice_id).await
    }

    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.api().void_invoice(invoice_id).await
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.create_and_pay_prepaid_invoice(charge).await?;
        Ok(())
    }

    async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.api()
            .pay_invoice_with_options(customer_id, invoice_id, can_surface_authentication_prompt)
            .await
    }

    async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        self.api().get_payment_intent(payment_intent_id).await
    }

    async fn should_send_invoices_by_email(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.api().should_send_invoices_by_email(customer_id).await
    }

    async fn change_plan_full(
        &self,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.api().change_plan_full(request).await
    }

    async fn subscribe_after_a_purchase(
        &self,
        customer_id: &str,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.api()
            .subscribe_after_a_purchase(customer_id, request)
            .await
    }

    async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        self.api().extend_trial_to_date(request).await
    }

    async fn update_customer_business_details(
        &self,
        details: CustomerBusinessDetails<'_>,
    ) -> Result<(), BillingError> {
        self.api().update_customer_business_details(details).await
    }

    async fn create_coupon(
        &self,
        coupon: ResellerCouponRequest<'_>,
    ) -> Result<String, BillingError> {
        self.api().create_coupon(coupon).await
    }
}

/// Returns `true` when Stripe reports a subscription is already missing or canceled
/// (so deleting a project whose subscription ended does not block deletion, `#14483` #6).
fn is_subscription_already_gone(status: u16, body_text: &str) -> bool {
    let Ok(body) = serde_json::from_str::<serde_json::Value>(body_text) else {
        return false;
    };
    let code = body["error"]["code"].as_str().unwrap_or_default();
    let msg = body["error"]["message"].as_str().unwrap_or_default();
    (status == 404 && code == "resource_missing")
        || msg.contains("No such subscription")
        || msg.contains("already been canceled")
}

fn parse_subscription_json(val: serde_json::Value) -> BillingSubscription {
    let items = val["items"]["data"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|it| SubscriptionItemSpec {
                    item_id: it["id"].as_str().unwrap_or_default().to_string(),
                    price_id: it["price"]["id"].as_str().unwrap_or_default().to_string(),
                    quantity: it["quantity"].as_u64(),
                })
                .collect()
        })
        .unwrap_or_default();
    BillingSubscription {
        id: val["id"].as_str().unwrap_or_default().to_string(),
        customer_id: val["customer"].as_str().unwrap_or_default().to_string(),
        status: val["status"].as_str().unwrap_or("active").to_string(),
        items,
        trial_end: val["trial_end"].as_i64(),
        collection_method: val["collection_method"].as_str().map(str::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;
    use axum::response::IntoResponse;
    use axum::routing::{get, post};
    use axum::Router;
    use parking_lot::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn verify_stripe_webhook_signature_rejects_all_invalid_shapes() -> TestResult {
        let body = br#"{"id":"evt_1"}"#;
        let secret = "whsec_test_123";
        let now = 1_700_000_000;
        let valid = sign_stripe_webhook_payload(body, secret, now)?;
        assert_eq!(
            verify_stripe_webhook_signature(body, &valid, secret, now)?,
            now
        );

        assert!(verify_stripe_webhook_signature(body, &valid, "   ", now).is_err());
        assert!(
            verify_stripe_webhook_signature(body, "bare,v0=deadbeef,v1=abcd", secret, now).is_err()
        );
        assert!(
            verify_stripe_webhook_signature(body, "t=1700000000,v0=deadbeef", secret, now).is_err()
        );
        let old = sign_stripe_webhook_payload(body, secret, now - 400)?;
        assert!(verify_stripe_webhook_signature(body, &old, secret, now).is_err());
        assert!(verify_stripe_webhook_signature(
            body,
            &format!("t={now},v1=0000000000000000"),
            secret,
            now
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn stripe_error_and_subscription_parsing_helpers() {
        assert_eq!(
            stripe_error_message("<html>502 Bad Gateway</html>"),
            "Invalid JSON received from the Stripe API"
        );
        assert!(matches!(
            stripe_json(StatusCode::OK, "not-json"),
            Err(BillingError::StripeApi { status: 200, .. })
        ));
        assert!(!is_subscription_already_gone(404, "plain text error"));
        assert!(is_subscription_already_gone(
            404,
            r#"{"error":{"code":"resource_missing","message":"gone"}}"#
        ));
        assert!(is_subscription_already_gone(
            400,
            r#"{"error":{"message":"No such subscription: sub_1"}}"#
        ));
        assert!(is_subscription_already_gone(
            400,
            r#"{"error":{"message":"Subscription has already been canceled"}}"#
        ));
        assert!(matches!(
            stripe_requires_action(
                r#"{"error":{"code":"authentication_required","payment_intent":{"client_secret":"pi_secret"}}}"#
            ),
            Some(BillingError::RequiresAction {
                payment_intent_client_secret: Some(ref secret),
            }) if secret == "pi_secret"
        ));

        let parsed = parse_subscription_json(serde_json::json!({
            "id": "sub_1",
            "customer": "cus_1",
            "status": "active",
            "items": {
                "data": [
                    { "id": "si_1", "price": { "id": "price_1" }, "quantity": 3 }
                ]
            }
        }));
        assert_eq!(parsed.items.len(), 1);
        assert_eq!(parsed.items[0].item_id, "si_1");
        assert_eq!(parsed.items[0].price_id, "price_1");
        assert_eq!(parsed.items[0].quantity, Some(3));
    }

    #[tokio::test]
    async fn stripe_provider_retries_429_and_5xx_and_maps_sca_and_transport_errors() -> TestResult {
        let get_calls = Arc::new(AtomicUsize::new(0));
        let post_calls = Arc::new(AtomicUsize::new(0));
        let post_idem_keys: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let get_calls_route = Arc::clone(&get_calls);
        let post_calls_route = Arc::clone(&post_calls);
        let post_idem_keys_route = Arc::clone(&post_idem_keys);

        let app = Router::new()
            .route(
                "/retry-429",
                get(move || {
                    let count = get_calls_route.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if count == 0 {
                            (
                                StatusCode::TOO_MANY_REQUESTS,
                                [("retry-after", "1")],
                                "slow down",
                            )
                                .into_response()
                        } else {
                            (StatusCode::OK, r#"{"ok":true}"#).into_response()
                        }
                    }
                }),
            )
            .route(
                "/retry-500",
                post(move |headers: HeaderMap| {
                    let count = post_calls_route.fetch_add(1, Ordering::SeqCst);
                    let key = headers
                        .get("idempotency-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    post_idem_keys_route.lock().push(key);
                    async move {
                        if count == 0 {
                            (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                r#"{"error":{"message":"transient"}}"#,
                            )
                                .into_response()
                        } else {
                            (StatusCode::OK, r#"{"id":"in_1"}"#).into_response()
                        }
                    }
                }),
            )
            .route(
                "/error-400",
                get(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        r#"{"error":{"message":"bad request"}}"#,
                    )
                }),
            )
            .route(
                "/sca",
                post(|| async {
                    (
                        StatusCode::PAYMENT_REQUIRED,
                        r#"{"error":{"code":"invoice_payment_intent_requires_action","payment_intent":{"client_secret":"pi_sec"}}}"#,
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    let _ = shutdown_rx.await;
                })
                .await;
        });

        let provider = StripeBillingProvider::new("sk_test", Some(format!("http://{addr}")))?
            .with_retry_scale_ms(1);

        let res = provider.get_with_429_retry("/retry-429").await?;
        assert_eq!(res["ok"], serde_json::json!(true));
        assert_eq!(get_calls.load(Ordering::SeqCst), 2);
        let get_err = provider
            .get_with_429_retry("/error-400")
            .await
            .err()
            .ok_or("expected 400 error")?;
        assert!(matches!(
            get_err,
            BillingError::StripeApi { status: 400, .. }
        ));

        let post_res = provider.post_form_with_retries("/retry-500", &[]).await?;
        assert_eq!(post_res["id"], serde_json::json!("in_1"));
        assert_eq!(post_calls.load(Ordering::SeqCst), 2);
        let idem_keys = post_idem_keys.lock().clone();
        assert_eq!(idem_keys.len(), 2);
        let first_key = idem_keys[0]
            .as_deref()
            .ok_or("expected Idempotency-Key header on first attempt")?;
        assert!(first_key.starts_with("stripe-node-retry-"));
        assert_eq!(idem_keys[1].as_deref(), Some(first_key));

        let sca_err = provider
            .post_form_with_retries("/sca", &[])
            .await
            .err()
            .ok_or("expected SCA error")?;
        assert!(matches!(
            sca_err,
            BillingError::RequiresAction {
                payment_intent_client_secret: Some(ref s),
            } if s == "pi_sec"
        ));

        let _ = shutdown_tx.send(());
        let _ = server.await;
        let closed_listener = TcpListener::bind("127.0.0.1:0").await?;
        let closed_addr = closed_listener.local_addr()?;
        drop(closed_listener);
        let dead_provider =
            StripeBillingProvider::new("sk_test", Some(format!("http://{closed_addr}")))?
                .with_retry_scale_ms(1);
        let transport_err = dead_provider
            .post_form_with_retries("/unreachable", &[])
            .await
            .err()
            .ok_or("expected transport error")?;
        assert!(matches!(
            transport_err,
            BillingError::StripeApi { status: 0, .. }
        ));
        Ok(())
    }
}
