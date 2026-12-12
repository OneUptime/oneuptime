//! Stripe billing provider, raw-body constant-time HMAC-SHA256 webhook verification,
//! metered usage reporting, retry ladders, billing HTTP routes, and worker job catalog (`#13753`).

use async_trait::async_trait;
use aws_lc_rs::hmac;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::Utc;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::caller::{thrown, unexplained, with_callers, Caller, EeAuth};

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

/// All 7 Enterprise Billing worker jobs (5 cron + 2 event-queued).
pub const BILLING_WORKER_JOBS: &[(&str, &str)] = &[
    ("MeteredPlan:ReportTelemetryMeteredPlan", "cron"),
    ("PaymentProvider:CheckSubscriptionStatus", "cron"),
    ("PaymentProvider:PopulatePlanNameInProject", "cron"),
    ("PaymentProvider:UpdateTeamMembersIfNull", "cron"),
    (
        "PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue",
        "cron",
    ),
    ("SyncTeamMemberSeats", "event"),
    ("ReportActiveMonitorUsage", "event"),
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

/// Billing error taxonomy.
#[derive(Error, Clone, PartialEq, Eq)]
pub enum BillingError {
    /// Billing is disabled on this installation (`IsBillingEnabled == false`).
    #[error("billing is disabled")]
    Disabled,
    /// Invalid configuration or input parameters.
    #[error("invalid billing input: {0}")]
    InvalidInput(String),
    /// Webhook signature verification failed or timestamp outside tolerance.
    #[error("invalid webhook signature: {0}")]
    InvalidWebhookSignature(String),
    /// Invoice payment requires customer SCA authentication (`3DS` / `requires_action`).
    /// The message never carries the client secret: errors end up in logs.
    #[error("invoice requires customer authentication")]
    RequiresAction {
        /// Optional Stripe PaymentIntent client secret for customer SCA completion,
        /// for the cardholder's browser only.
        payment_intent_client_secret: Option<String>,
    },
    /// Upstream Stripe HTTP error.
    #[error("stripe api error (status {status}): {message}")]
    StripeApi {
        /// HTTP status code (0 for transport error).
        status: u16,
        /// What Stripe said went wrong ([`stripe_error_message`]), never its
        /// whole answer.
        message: String,
    },
}

/// Printing an error never shows a PaymentIntent's client secret: errors are
/// logged, and the secret completes the cardholder's payment.
impl fmt::Debug for BillingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("Disabled"),
            Self::InvalidInput(detail) => f.debug_tuple("InvalidInput").field(detail).finish(),
            Self::InvalidWebhookSignature(detail) => f
                .debug_tuple("InvalidWebhookSignature")
                .field(detail)
                .finish(),
            Self::RequiresAction {
                payment_intent_client_secret,
            } => f
                .debug_struct("RequiresAction")
                .field(
                    "has_payment_intent_client_secret",
                    &payment_intent_client_secret.is_some(),
                )
                .finish_non_exhaustive(),
            Self::StripeApi { status, message } => f
                .debug_struct("StripeApi")
                .field("status", status)
                .field("message", message)
                .finish(),
        }
    }
}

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

/// Subscription item descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionItemSpec {
    /// Stripe subscription item ID (`si_...`).
    pub item_id: String,
    /// Stripe price ID (`price_...`).
    pub price_id: String,
    /// Current seat/unit quantity (None for metered items).
    pub quantity: Option<u64>,
}

/// Subscription snapshot returned by `BillingProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingSubscription {
    /// Stripe subscription ID (`sub_...`).
    pub id: String,
    /// Customer ID (`cus_...`).
    pub customer_id: String,
    /// Subscription status (`active`, `trialing`, `past_due`, `canceled`, etc.).
    pub status: String,
    /// Active subscription items.
    pub items: Vec<SubscriptionItemSpec>,
    /// Trial end epoch seconds if trialing.
    pub trial_end: Option<i64>,
}

/// Result of paying a Stripe invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoicePaymentResult {
    /// Invoice ID (`in_...`).
    pub invoice_id: String,
    /// Final invoice status (`paid`, `open`, etc.).
    pub status: String,
}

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

/// Enterprise BillingProvider contract mirroring `ee/Server/Billing/`.
#[async_trait]
pub trait BillingProvider: Send + Sync + fmt::Debug {
    /// Creates a customer with `DEFAULT_STRIPE_INVOICE_FOOTER`.
    async fn create_customer(&self, email: &str, name: &str) -> Result<String, BillingError>;

    /// Subscribes `customer_id` to `plan_price_id` with `quantity` seats and optional trial days.
    async fn subscribe_to_plan(
        &self,
        customer_id: &str,
        plan_price_id: &str,
        quantity: u64,
        trial_days: Option<u32>,
    ) -> Result<BillingSubscription, BillingError>;

    /// Subscribes `customer_id` to a metered price plan.
    async fn subscribe_to_metered_plan(
        &self,
        customer_id: &str,
        metered_price_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// Changes plan on `subscription_id`, stripping any `RETIRED_LICENSED_METERED_PRICE_IDS`
    /// without proration.
    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// Changes quantity ONLY on the item whose `price_id == plan_price_id`
    /// (protects negotiated custom deals from accidental quantity overrides).
    async fn change_quantity(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        plan_price_id: &str,
        quantity: u64,
    ) -> Result<bool, BillingError>;

    /// Reports metered usage using `billing_report_id` as the Stripe `Idempotency-Key`.
    async fn add_or_update_metered_pricing(
        &self,
        subscription_item_id: &str,
        quantity: u64,
        billing_report_id: &str,
    ) -> Result<(), BillingError>;

    /// Pays an invoice, mapping `invoice_payment_intent_requires_action` /
    /// `authentication_required` into `BillingError::RequiresAction`.
    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError>;

    /// Extends trial capped at `MAX_TRIAL_LENGTH_IN_DAYS = 730`.
    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError>;

    /// Cancels a subscription with the `[1s, 3s]` retry ladder.
    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError>;

    /// Returns a customer's account balance in minor currency units.
    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError>;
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
        let client = reqwest::Client::builder()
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
        idempotency_key: Option<&str>,
        max_retries: usize,
    ) -> Result<serde_json::Value, BillingError> {
        let url = format!("{}{path}", self.api_base);
        let mut attempt = 0;
        loop {
            let mut req = self
                .client
                .post(&url)
                .bearer_auth(&self.secret_key)
                .header("Stripe-Version", PINNED_STRIPE_VERSION)
                .form(form);
            if let Some(idem) = idempotency_key {
                req = req.header("Idempotency-Key", idem);
            }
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
            if !retryable || attempt >= max_retries {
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
    async fn create_customer(&self, email: &str, name: &str) -> Result<String, BillingError> {
        let form = [
            ("email", email.to_string()),
            ("name", name.to_string()),
            (
                "invoice_settings[footer]",
                DEFAULT_STRIPE_INVOICE_FOOTER.to_string(),
            ),
        ];
        let val = self
            .post_form_with_retries("/customers", &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
        val["id"]
            .as_str()
            .map(ToString::to_string)
            .ok_or_else(|| BillingError::StripeApi {
                status: 200,
                message: "Stripe createCustomer missing id".to_string(),
            })
    }

    async fn subscribe_to_plan(
        &self,
        customer_id: &str,
        plan_price_id: &str,
        quantity: u64,
        trial_days: Option<u32>,
    ) -> Result<BillingSubscription, BillingError> {
        let mut form = vec![
            ("customer", customer_id.to_string()),
            ("items[0][price]", plan_price_id.to_string()),
            ("items[0][quantity]", quantity.max(1).to_string()),
        ];
        if let Some(days) = trial_days {
            form.push((
                "trial_period_days",
                days.min(MAX_TRIAL_LENGTH_IN_DAYS).to_string(),
            ));
        }
        let val = self
            .post_form_with_retries("/subscriptions", &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
        Ok(parse_subscription_json(val, customer_id))
    }

    async fn subscribe_to_metered_plan(
        &self,
        customer_id: &str,
        metered_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        let form = [
            ("customer", customer_id.to_string()),
            ("items[0][price]", metered_price_id.to_string()),
        ];
        let val = self
            .post_form_with_retries("/subscriptions", &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
        Ok(parse_subscription_json(val, customer_id))
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        // Strip retired licensed metered price IDs without proration. Every item
        // sent gets an index of its own: `items[n][...]`, n counting the items.
        let mut items: Vec<[(String, String); 2]> = Vec::new();
        let mut strips_retired = false;
        let mut replaced_primary = false;
        for item in current_items {
            let idx = items.len();
            if RETIRED_LICENSED_METERED_PRICE_IDS.contains(&item.price_id.as_str()) {
                items.push([
                    (format!("items[{idx}][id]"), item.item_id.clone()),
                    (format!("items[{idx}][deleted]"), "true".to_string()),
                ]);
                strips_retired = true;
            } else if !replaced_primary {
                items.push([
                    (format!("items[{idx}][id]"), item.item_id.clone()),
                    (
                        format!("items[{idx}][price]"),
                        new_plan_price_id.to_string(),
                    ),
                ]);
                replaced_primary = true;
            }
        }
        let mut fields: Vec<(String, String)> = items.into_iter().flatten().collect();
        if !replaced_primary {
            let idx = fields.len() / 2;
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
        let val = self
            .post_form_with_retries(&path, &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
        Ok(parse_subscription_json(val, ""))
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        plan_price_id: &str,
        quantity: u64,
    ) -> Result<bool, BillingError> {
        // Protect negotiated deals: ONLY update item whose price matches `plan_price_id`.
        let Some(target) = current_items.iter().find(|i| i.price_id == plan_price_id) else {
            return Ok(false);
        };
        let path = format!("/subscriptions/{subscription_id}");
        let form = [
            ("items[0][id]", target.item_id.clone()),
            ("items[0][quantity]", quantity.max(1).to_string()),
        ];
        let _ = self
            .post_form_with_retries(&path, &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
        Ok(true)
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_item_id: &str,
        quantity: u64,
        billing_report_id: &str,
    ) -> Result<(), BillingError> {
        if billing_report_id.trim().is_empty() {
            return Err(BillingError::InvalidInput(
                "billing_report_id is required as idempotency key".to_string(),
            ));
        }
        let path = format!("/subscription_items/{subscription_item_id}/usage_records");
        let form = [
            ("quantity", quantity.to_string()),
            ("action", "set".to_string()),
        ];
        let _ = self
            .post_form_with_retries(
                &path,
                &form,
                Some(billing_report_id),
                STRIPE_MAX_NETWORK_RETRIES,
            )
            .await?;
        Ok(())
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        let path = format!("/invoices/{invoice_id}/pay");
        let val = self
            .post_form_with_retries(&path, &[], None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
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
        let _ = self
            .post_form_with_retries(&path, &form, None, STRIPE_MAX_NETWORK_RETRIES)
            .await?;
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
}

fn parse_subscription_json(val: serde_json::Value, fallback_customer: &str) -> BillingSubscription {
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
        customer_id: val["customer"]
            .as_str()
            .unwrap_or(fallback_customer)
            .to_string(),
        status: val["status"].as_str().unwrap_or("active").to_string(),
        items,
        trial_end: val["trial_end"].as_i64(),
    }
}

// ============================================================================
// Billing Axum Router (Per-Route Auth, Enabled Only When IsBillingEnabled)
// ============================================================================

/// Shared runtime state for Billing HTTP routes.
pub struct BillingApiState {
    /// Whether SaaS billing is enabled (`IsBillingEnabled`).
    pub is_billing_enabled: bool,
    /// Stripe webhook signing secret (`BILLING_WEBHOOK_SECRET`).
    pub webhook_secret: String,
    /// Billing provider implementation.
    pub provider: Arc<dyn BillingProvider>,
    /// Project pay-as-you-go eligibility map (`project_id -> is_allowed`).
    pub payg_allowed: RwLock<HashMap<String, bool>>,
    /// Project-to-customer mapping (`project_id -> stripe_customer_id`).
    pub project_customers: RwLock<HashMap<String, String>>,
    /// Recorded webhook events processed (for payment method cache refresh & subscription sync).
    pub handled_events: RwLock<Vec<String>>,
}

impl fmt::Debug for BillingApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BillingApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish()
    }
}

/// Builds the Billing Axum router mounted under `/api` (per-route auth only, never blanket
/// layer): the webhook is Stripe's, the other routes take their caller from the session
/// through the caller layer `auth` backs.
pub fn build_billing_router(state: Arc<BillingApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/billing/webhook", post(billing_webhook_handler))
        .route(
            "/billing/pay-as-you-go-status",
            get(pay_as_you_go_status_handler),
        )
        .route("/billing/customer-balance", get(customer_balance_handler))
        .with_state(state);
    with_callers(router, auth)
}

async fn billing_webhook_handler(
    State(state): State<Arc<BillingApiState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    // `BillingAPI`'s `/billing/webhook`, in its order and words.
    if !state.is_billing_enabled {
        let answer = serde_json::json!({ "message": "Billing is not enabled" });
        return (StatusCode::OK, Json(answer)).into_response();
    }
    if state.webhook_secret.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing webhook secret is not configured",
        );
    }
    let signature = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .filter(|signature| !signature.is_empty());
    let Some(signature) = signature else {
        return thrown(StatusCode::BAD_REQUEST, "Missing Stripe signature header");
    };
    if raw_body.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Missing raw body for webhook verification",
        );
    }
    // stripe-node's `constructEvent` refuses a signature with a
    // `StripeSignatureVerificationError`, and a body that is not an event with a
    // `SyntaxError`: neither is one of OneUptime's exceptions, so Node answers
    // its unexplained 500.
    let now = Utc::now().timestamp();
    let verified =
        verify_stripe_webhook_signature(&raw_body, signature, &state.webhook_secret, now);
    let event = verified
        .ok()
        .and_then(|_| serde_json::from_slice::<StripeWebhookEvent>(&raw_body).ok());
    let Some(event) = event else {
        tracing::error!("A Stripe webhook was refused: not signed by Stripe, or not an event.");
        return unexplained(&headers);
    };
    match event.event_type.as_str() {
        "payment_method.attached"
        | "payment_method.detached"
        | "customer.subscription.updated"
        | "customer.subscription.deleted"
        | "invoice.payment_succeeded"
        | "invoice.payment_failed" => {
            state
                .handled_events
                .write()
                .push(format!("{}:{}", event.event_type, event.id));
        }
        _ => {}
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "received": true })),
    )
        .into_response()
}

/// `GET /billing/pay-as-you-go-status` (`BillingAPI`): whether the project may run
/// pay-as-you-go work, for a signed-in member of it or a master admin.
async fn pay_as_you_go_status_handler(
    State(state): State<Arc<BillingApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let Some(pid) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "Project ID is required");
    };
    // Members read the feature gate, never card or invoice details (Node:
    // `CallerPermission.isProjectMember`), and so do master admins.
    if !session.is_project_member() && !session.is_master_admin() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You do not have access to this project",
        );
    }
    // `PayAsYouGoBillingService.canUsePayAsYouGo`: with billing off, every project may.
    let is_allowed =
        !state.is_billing_enabled || state.payg_allowed.read().get(pid).copied().unwrap_or(false);
    (
        StatusCode::OK,
        Json(serde_json::json!({ "isAllowed": is_allowed })),
    )
        .into_response()
}

/// `GET /billing/customer-balance` (`BillingAPI`): the project's Stripe balance, for
/// whoever reads its billing, or a master admin.
async fn customer_balance_handler(
    State(state): State<Arc<BillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    if !state.is_billing_enabled {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        );
    }
    if !session.holds_any_of(PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS)
        && !session.is_master_admin()
    {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You need Project Owner, Manage Billing or a billing role to view the billing balance.",
        );
    }
    // Node looks the project up by the one the request names (`getTenantId`), and
    // `findOneById` refuses a lookup with no id.
    let Some(pid) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "findOneById.id is required");
    };
    let customer_id = state.project_customers.read().get(pid).cloned();
    let Some(cid) = customer_id else {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Payment Provider customer not found",
        );
    };
    match state.provider.get_customer_balance(&cid).await {
        // Stripe counts cents; the route answers dollars, as Node's getCustomerBalance does.
        Ok(balance_in_cents) => (
            StatusCode::OK,
            Json(serde_json::json!({ "balance": balance_in_cents as f64 / 100.0 })),
        )
            .into_response(),
        // Node's provider refuses a deleted customer with a `BadDataException`;
        // anything else Stripe answers reaches its error handler as a raw
        // `StripeError`, answered as a failure it cannot explain.
        Err(BillingError::InvalidInput(message)) => thrown(StatusCode::BAD_REQUEST, &message),
        Err(err) => {
            tracing::error!(error = %err, "Reading a project's Stripe balance failed.");
            unexplained(&headers)
        }
    }
}
