//! PostgreSQL-backed Enterprise Billing store, `/api/billing/*` & custom billing POST routes,
//! `EnterpriseBillingProvider`, `PgPayAsYouGoService`, `PgNotificationRechargeService`, and
//! all 7 billing reconciliation/reporting jobs over `Project`, `BillingInvoice`,
//! `BillingPaymentMethod`, `PromoCode`, `TeamMember`, `Monitor`, `MonitorProbe`, and
//! `TelemetryUsageBilling`.

use crate::billing::{
    verify_stripe_webhook_signature, BillingError, BillingProvider, BillingService,
    BillingSettings, BillingSubscription, ChangePlanOutcome, ChangePlanRequest,
    CustomerBusinessDetails, ExtendTrialRequest, Invoice, InvoiceCharge, InvoiceEmailOptions,
    InvoicePaymentResult, LiveUsageAuthorization, MarketplaceBalanceRecharge,
    MarketplaceBalanceType, MeteredPaymentCheck, MeteredPlanPrice, MeteredUsageWriteOptions,
    NewCustomer, PaymentIntentState, PaymentMethod, PlanSubscription, ProductType,
    ResellerCouponRequest, StripeBillingProvider, StripeInvoiceEmailDetails, StripeWebhookEvent,
    SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans,
    SubscriptionStatus, SubscriptionStatusPage, NO_PAYMENT_METHODS_MESSAGE,
    PROJECT_CUSTOMER_BALANCE_READ_PERMISSIONS,
};
use crate::caller::{thrown, unexplained, with_callers, Caller, EeAuth};
use crate::marketplace::CloudMarketplaceKind;
use crate::pg_marketplace::PgMarketplaceStore;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use chrono::{DateTime, Duration as ChronoDuration, NaiveTime, Utc};
use futures::future::join_all;
use ou_base_api::session_token::is_valid_email;
use ou_billing::{MeteredPlanReportOptions, ServerMeteredPlan, SubscriptionPlan, Trial};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::saas_analytics::{
    BillingInvoicePaidReport, BillingSubscriptionEndedReport, SaasAnalytics,
};
use ou_notifications::email_address::to_email;
use ou_notifications::email_service::{
    EmailSendOptions, MailService, OutgoingEmail, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_runtime::app_metrics::access::{
    count_billing_metered_report, count_billing_metered_report_pass_started, count_billing_webhook,
    record_billing_metered_report_pass_finished, set_billing_metered_report_pass_projects_left,
    BillingWebhookOutcome,
};
use ou_telemetry_jobs::telemetry_usage::billed::UsageProduct;
use ou_telemetry_jobs::telemetry_usage::staging::{UsageCost, UsageStaging};
use parking_lot::Mutex as ParkingMutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Who may add a payment method (`PAYMENT_METHOD_ADD_PERMISSIONS`, `ProjectBilling.ts`).
pub const PAYMENT_METHOD_ADD_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ManageProjectBilling",
    "CreateBillingPaymentMethod",
];

/// Who may change the default payment method (`PAYMENT_METHOD_SET_DEFAULT_PERMISSIONS`).
pub const PAYMENT_METHOD_SET_DEFAULT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ManageProjectBilling",
    "CreateBillingPaymentMethod",
    "EditBillingPaymentMethod",
];

/// Who may pay project invoices (`PROJECT_INVOICE_PAY_PERMISSIONS`).
pub const PROJECT_INVOICE_PAY_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ManageProjectBilling", "EditInvoices"];

/// Valkey namespace for pay-as-you-go verdicts (`PayAsYouGoBillingService.ts`).
pub const BILLING_ADMISSION_NAMESPACE: &str = "billing-admission";

/// Valkey namespace for recently-synced invoice lists (`BillingInvoiceService.ts`).
pub const INVOICE_LIST_READ_NAMESPACE: &str = "billing-invoice-list-read";

/// Semaphore namespace for one invoice-list refresh at a time (`BillingInvoiceService.ts`).
pub const INVOICE_LIST_LOCK_NAMESPACE: &str = "BillingInvoiceService.readInvoiceList";

/// Semaphore namespace for subscription refresh (preserves Node's exact spelling).
pub const REFRESH_SUBSCRIPTION_LOCK_NAMESPACE: &str =
    "BillingInoviceService.refreshSubscriptionStatus";

/// Valkey key for the daily subscription-status reconciliation cursor.
pub const SUBSCRIPTION_STATUS_PASS_KEY: &str = "billing-subscription-status-pass-v1";

/// Valkey key for the daily metered-usage report pass cursor.
pub const METERED_REPORT_PASS_KEY: &str = "billing-metered-report-pass-v1";

/// Semaphore namespace for the daily metered-usage cron pass.
pub const METERED_REPORT_LOCK_NAMESPACE: &str = "Workers.Cron";

/// Semaphore key for the daily metered-usage cron pass.
pub const METERED_REPORT_LOCK_KEY: &str = "MeteredPlan:ReportTelemetryMeteredPlan";

/// Semaphore namespace for SMS/Call notification balance recharge.
pub const NOTIFICATION_RECHARGE_LOCK_NAMESPACE: &str = "NotificationService.recharge";

/// Semaphore namespace for per-project team seat synchronization.
pub const TEAM_MEMBER_SEAT_SYNC_LOCK_NAMESPACE: &str = "TeamMemberService.syncSeats";

/// How long an invoice list read stays fresh in Valkey (5 minutes).
pub const INVOICE_LIST_FRESH_FOR_SECS: u64 = 300;

/// How long a positive pay-as-you-go verdict is kept in Valkey (10 minutes).
pub const ADMISSION_APPROVAL_TTL_SECS: u64 = 600;

/// How long a negative pay-as-you-go verdict is kept in Valkey (1 minute).
pub const ADMISSION_DENIAL_TTL_SECS: u64 = 60;

/// How long a project's pay-as-you-go generation counter is kept in Valkey (24 hours).
pub const ADMISSION_GENERATION_TTL_SECS: u64 = 86_400;

/// How long a kept payment-method answer on `Project` is trusted before re-reading Stripe (24 hours).
pub const KEPT_PAYMENT_METHOD_MAX_AGE_SECS: i64 = 86_400;

/// How long pass cursors stay in Valkey (30 days).
pub const PASS_CURSOR_TTL_SECS: u64 = 30 * 86_400;

/// Active subscription statuses (`SubscriptionStatusUtil.getActiveSubscriptionStatuses`).
pub const ACTIVE_SUBSCRIPTION_STATUSES: &[&str] = &["active", "trialing"];

/// Stripe webhook events that synchronize subscription statuses (`SUBSCRIPTION_STATUS_STRIPE_WEBHOOK_EVENTS`).
pub const SUBSCRIPTION_STATUS_WEBHOOK_EVENTS: &[&str] = &[
    "customer.subscription.created",
    "customer.subscription.updated",
    "customer.subscription.deleted",
    "invoice.paid",
    "invoice.payment_failed",
];

/// Fallback message when Stripe declines without a cardholder message (`PAYMENT_PROVIDER_REFUSED_MESSAGE`).
pub const PAYMENT_PROVIDER_REFUSED_MESSAGE: &str =
    "The payment provider did not accept this payment.";

/// Node's `PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE`.
pub const PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE: &str = "Add a payment method in Project Settings > Billing and Invoices > Billing before using paid monitoring or telemetry. These features have usage charges even on the Free plan. Manual monitors remain free.";

/// Node's minimum SMS/Call manual recharge amount in USD.
pub const MIN_NOTIFICATION_RECHARGE_USD: f64 = 20.0;

/// Node's maximum SMS/Call manual recharge amount in USD.
pub const MAX_NOTIFICATION_RECHARGE_USD: f64 = 1000.0;

const ZERO_DECIMAL_CURRENCIES: &[&str] = &[
    "bif", "clp", "djf", "gnf", "jpy", "kmf", "krw", "mga", "pyg", "rwf", "ugx", "vnd", "vuv",
    "xaf", "xof", "xpf",
];

const THREE_DECIMAL_CURRENCIES: &[&str] = &["bhd", "jod", "kwd", "omr", "tnd"];

/// Formats a Stripe card/provider refusal into Node's actionable message (`getPaymentNotCompletedMessage`).
pub fn format_payment_not_completed_message(provider_message: &str) -> String {
    let trimmed = provider_message.trim();
    let msg = if trimmed.is_empty() {
        PAYMENT_PROVIDER_REFUSED_MESSAGE
    } else {
        trimmed
    };
    let sentence = if msg.ends_with('.') || msg.ends_with('!') || msg.ends_with('?') {
        msg.to_string()
    } else {
        format!("{msg}.")
    };
    format!(
        "Your payment could not be completed: {sentence} Please update your payment method in Project Settings > Billing and Invoices > Billing and try again."
    )
}

/// Formats Node's `MarketplaceChargeService.getInactivePurchaseMessage`.
pub fn inactive_marketplace_purchase_message(marketplace: Option<&str>) -> String {
    let name = match marketplace.map(str::trim) {
        Some("aws") => "AWS Marketplace",
        Some("azure") => "Microsoft Azure Marketplace",
        Some("gcp" | "google-cloud") => "Google Cloud Marketplace",
        Some("vercel") => "Vercel Marketplace",
        _ => "its cloud marketplace",
    };
    format!(
        "This project is billed through {name}, and its subscription there is not active. Resolve it on {name}, then try again."
    )
}

/// Parses a comma/semicolon/whitespace-separated list of email addresses, deduplicating lowercase valid addresses.
pub fn parse_email_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        let lower = part.trim().to_lowercase();
        if !lower.is_empty() && is_valid_email(&lower) && !out.contains(&lower) {
            out.push(lower);
        }
    }
    out
}

/// Converts Stripe minor currency units into major units honoring zero- and three-decimal currencies.
pub fn amount_in_major_units(amount_minor: i64, currency: &str) -> f64 {
    let lower = currency.trim().to_ascii_lowercase();
    if ZERO_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64
    } else if THREE_DECIMAL_CURRENCIES.contains(&lower.as_str()) {
        amount_minor as f64 / 1000.0
    } else {
        amount_minor as f64 / 100.0
    }
}

/// Node's `SubscriptionStatusSync.getStatusToStore`: an inactive status is stored
/// only while the customer still has an unpaid invoice (`open` or `uncollectible`).
pub fn status_to_store(
    status: SubscriptionStatus,
    has_unpaid_invoices: bool,
) -> SubscriptionStatus {
    if matches!(
        status,
        SubscriptionStatus::Active | SubscriptionStatus::Trialing
    ) {
        return status;
    }
    if has_unpaid_invoices {
        status
    } else {
        SubscriptionStatus::Active
    }
}

/// Returns `true` when `status` is an active subscription status (`active` or `trialing`).
pub fn is_subscription_status_active(status: &str) -> bool {
    ACTIVE_SUBSCRIPTION_STATUSES.contains(&status)
}

/// Parses a stored subscription status string into [`SubscriptionStatus`].
pub fn parse_subscription_status(raw: &str) -> SubscriptionStatus {
    match raw.trim() {
        "active" => SubscriptionStatus::Active,
        "trialing" => SubscriptionStatus::Trialing,
        "past_due" => SubscriptionStatus::PastDue,
        "canceled" => SubscriptionStatus::Canceled,
        "unpaid" => SubscriptionStatus::Unpaid,
        "incomplete" => SubscriptionStatus::Incomplete,
        "incomplete_expired" => SubscriptionStatus::IncompleteExpired,
        "paused" => SubscriptionStatus::Paused,
        _ => SubscriptionStatus::Canceled,
    }
}

fn parse_marketplace_kind(raw: &str) -> Option<CloudMarketplaceKind> {
    match raw.trim() {
        "aws" => Some(CloudMarketplaceKind::Aws),
        "azure" => Some(CloudMarketplaceKind::Azure),
        "gcp" | "google-cloud" => Some(CloudMarketplaceKind::GoogleCloud),
        "vercel" => Some(CloudMarketplaceKind::Vercel),
        _ => None,
    }
}

/// Default number of projects reported concurrently during the metered usage pass
/// (`BILLING_METERED_REPORT_CONCURRENCY`, Node's `ReportTelemetryMeteredPlan.ts`).
pub const DEFAULT_BILLING_METERED_REPORT_CONCURRENCY: usize = 5;

/// Default minimum spacing in milliseconds between Stripe metered usage writes during the
/// daily report pass (`BILLING_STRIPE_MIN_INTERVAL_MS`, Node's `PaymentProviderWritePacer.ts`).
pub const DEFAULT_BILLING_STRIPE_MIN_INTERVAL_MS: u64 = 100;

/// Concurrency and Stripe write-pacing settings for `MeteredPlan:ReportTelemetryMeteredPlan`
/// (`#14693`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeteredReportTuning {
    /// Projects reported concurrently within each page (minimum 1, default 5).
    pub concurrency: usize,
    /// Minimum spacing between Stripe metered usage writes across all concurrent workers in
    /// the pass (`Duration::ZERO` disables pacing; default 100 ms).
    pub stripe_min_interval: Duration,
}

impl Default for MeteredReportTuning {
    fn default() -> Self {
        Self {
            concurrency: DEFAULT_BILLING_METERED_REPORT_CONCURRENCY,
            stripe_min_interval: Duration::from_millis(DEFAULT_BILLING_STRIPE_MIN_INTERVAL_MS),
        }
    }
}

impl MeteredReportTuning {
    /// Reads `BILLING_METERED_REPORT_CONCURRENCY` (min 1, default 5) and
    /// `BILLING_STRIPE_MIN_INTERVAL_MS` (min 0, default 100) from `env`.
    pub fn from_env(env: &EnvSource) -> Self {
        let mut warnings = Vec::new();
        let concurrency = env.parse_int(
            "BILLING_METERED_REPORT_CONCURRENCY",
            DEFAULT_BILLING_METERED_REPORT_CONCURRENCY as i64,
            Some(1),
            None,
            &mut warnings,
        ) as usize;
        let interval_ms = env.parse_int(
            "BILLING_STRIPE_MIN_INTERVAL_MS",
            DEFAULT_BILLING_STRIPE_MIN_INTERVAL_MS as i64,
            Some(0),
            None,
            &mut warnings,
        ) as u64;
        Self {
            concurrency,
            stripe_min_interval: Duration::from_millis(interval_ms),
        }
    }
}

/// Spaces a metered report pass's usage writes to Stripe (Node's `PaymentProviderWritePacer`,
/// `#14693`). Only actual writes wait: the first write starts immediately, projects with
/// nothing to report never wait, and concurrent workers reserve consecutive slots atomically
/// before sleeping. Interactive writes (monitor create/delete) do not use this pacer.
#[derive(Debug)]
pub struct PaymentProviderWritePacer {
    min_interval: Duration,
    next_write_at: ParkingMutex<Option<Instant>>,
}

impl PaymentProviderWritePacer {
    /// Creates a pacer spacing writes by at least `min_interval` (`Duration::ZERO` disables pacing).
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            next_write_at: ParkingMutex::new(None),
        }
    }

    /// Claims the next write slot and waits until it opens.
    pub async fn before_write(&self) {
        if self.min_interval.is_zero() {
            return;
        }
        let wait = {
            let mut next = self.next_write_at.lock();
            let now = Instant::now();
            let write_at = match *next {
                Some(scheduled) if scheduled > now => scheduled,
                _ => now,
            };
            *next = Some(write_at + self.min_interval);
            write_at.saturating_duration_since(now)
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

/// Builds a [`BillingSettings`] from `env` (`BILLING_ENABLED`, `BILLING_PRIVATE_KEY`,
/// `WATCHED_TABLE_STRIPE_PRICE_ID`).
pub fn billing_settings_from_env(env: &EnvSource) -> BillingSettings {
    let mut warnings = Vec::new();
    let enabled = env.parse_switch("BILLING_ENABLED", false, false, &mut warnings);
    let private_key = env.get_non_empty("BILLING_PRIVATE_KEY").unwrap_or_default();
    let watched = env
        .get_non_empty("WATCHED_TABLE_STRIPE_PRICE_ID")
        .unwrap_or_default();
    BillingSettings::new(enabled, &private_key, &watched)
}

/// Reads configured `SUBSCRIPTION_PLAN_*` variables from `env`.
pub fn subscription_plans_from_env(env: &EnvSource) -> SubscriptionPlans {
    let vars: Vec<(String, String)> = [
        "SUBSCRIPTION_PLAN_FREE",
        "SUBSCRIPTION_PLAN_BASIC",
        "SUBSCRIPTION_PLAN_GROWTH",
        "SUBSCRIPTION_PLAN_SCALE",
        "SUBSCRIPTION_PLAN_ENTERPRISE",
    ]
    .into_iter()
    .filter_map(|k| env.get_non_empty(k).map(|v| (k.to_string(), v)))
    .collect();
    SubscriptionPlans::from_env(vars)
}

// ============================================================================
// Billing Mailer & Marketing Events
// ============================================================================

/// Outbound transactional email delivery for billing (invoices, overdue notices, recharge confirmations).
#[async_trait]
pub trait BillingMailer: Send + Sync + fmt::Debug {
    /// Renders `template` (e.g. `"Invoice.hbs"`, `"ProjectSubscriptionOverdue.hbs"`) and sends it.
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String>;

    /// Emails `message` - HTML for the `SimpleMessage` info block - to `owner_id`, one of a
    /// project's owners, under `subject` (`ProjectService.sendOwnerEmail`).
    async fn send_owner_email(
        &self,
        recipient: &str,
        owner_id: Uuid,
        subject: &str,
        message: &str,
        project_id: Uuid,
    ) -> Result<(), String> {
        let _ = owner_id;
        self.send_template(
            recipient,
            subject,
            "SimpleMessage.hbs",
            simple_message_vars(subject, message),
            Some(project_id),
        )
        .await
    }
}

/// What the `SimpleMessage` template is filled in with: its title and its info block.
fn simple_message_vars(subject: &str, message: &str) -> Map<String, Value> {
    let mut vars = Map::new();
    vars.insert("subject".to_string(), Value::String(subject.to_string()));
    vars.insert("message".to_string(), Value::String(message.to_string()));
    vars
}

/// Production [`BillingMailer`] backed by `ou_notifications::email_service::MailService`.
pub struct NotificationBillingMailer {
    service: Arc<MailService>,
}

impl fmt::Debug for NotificationBillingMailer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NotificationBillingMailer { .. }")
    }
}

impl NotificationBillingMailer {
    /// Wraps `service`.
    pub fn new(service: Arc<MailService>) -> Self {
        Self { service }
    }

    /// Builds a production mailer over PostgreSQL `GlobalConfig` / `GLOBAL_EMAIL_*` settings.
    pub fn from_env(
        pool: PgPool,
        env: &EnvSource,
        cache: Option<Arc<dyn CacheBackend>>,
        dashboard_url: &str,
    ) -> Self {
        let mut warnings = Vec::new();
        let billing_enabled = env.parse_switch("BILLING_ENABLED", false, false, &mut warnings);
        let block_private = env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            billing_enabled,
            false,
            &mut warnings,
        );
        let cache_backend: Arc<dyn CacheBackend> =
            cache.unwrap_or_else(|| Arc::new(LocalCacheBackend::new(64)));
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        ));
        let store = Arc::new(PgEmailStore::new(pg_service));
        let transports = Arc::new(ProviderMailTransports::new(
            cache_backend,
            EgressPolicy::new(block_private),
        ));
        let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
            .iter()
            .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
            .collect();
        let env_reading = read_server_email_environment(&values);
        let render_settings = EmailRenderSettings {
            branding: None,
            is_billing_enabled: billing_enabled,
            server_support_email: None,
            year: None,
        };
        let admin_url = format!("{}/admin", dashboard_url.trim_end_matches('/'));
        let service = MailService::new(store, transports, env_reading, render_settings, admin_url);
        Self::new(Arc::new(service))
    }
}

#[async_trait]
impl BillingMailer for NotificationBillingMailer {
    async fn send_template(
        &self,
        recipient: &str,
        subject: &str,
        template: &str,
        vars: Map<String, Value>,
        project_id: Option<Uuid>,
    ) -> Result<(), String> {
        let to_email = to_email(recipient)?;
        let email = OutgoingEmail {
            to_email,
            envelope: EmailEnvelope {
                subject: subject.to_string(),
                template_type: Some(template.to_string()),
                vars,
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            project_id: project_id.map(|id| id.to_string()),
            ..EmailSendOptions::default()
        };
        self.service
            .send(&email, &options)
            .await
            .map_err(|e| e.to_string())
    }

    /// The subject goes as it is written: a project's name in it is never read as a template.
    async fn send_owner_email(
        &self,
        recipient: &str,
        owner_id: Uuid,
        subject: &str,
        message: &str,
        project_id: Uuid,
    ) -> Result<(), String> {
        let email = OutgoingEmail {
            to_email: to_email(recipient)?,
            envelope: EmailEnvelope {
                subject: subject.to_string(),
                is_subject_literal: true,
                template_type: Some("SimpleMessage.hbs".to_string()),
                vars: simple_message_vars(subject, message),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        };
        let mut options = EmailSendOptions {
            project_id: Some(project_id.to_string()),
            ..EmailSendOptions::default()
        };
        options.about.user_id = Some(owner_id.to_string());
        self.service
            .send(&email, &options)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Formats and emails `Invoice.hbs` to `recipients` (or falls back to `details.customer_email`).
/// Returns how many emails were delivered; delivery errors are logged and never fail the caller.
pub async fn send_invoice_email(
    mailer: &dyn BillingMailer,
    details: &StripeInvoiceEmailDetails,
    explicit_recipients: &[String],
    project_id: Option<Uuid>,
    dashboard_url: &str,
    now: DateTime<Utc>,
) -> usize {
    let recipients: Vec<String> = if !explicit_recipients.is_empty() {
        explicit_recipients.to_vec()
    } else if let Some(customer_email) = details.customer_email.as_deref() {
        parse_email_list(customer_email)
    } else {
        Vec::new()
    };
    if recipients.is_empty() {
        return 0;
    }

    let invoice_number = details.number.as_deref().unwrap_or(&details.id);
    let invoice_date = details
        .created
        .and_then(|ts| DateTime::from_timestamp(ts, 0))
        .unwrap_or(now)
        .format("%b %d, %Y")
        .to_string();
    let amount = format!(
        "{:.2} {}",
        details.amount_due as f64 / 100.0,
        details.currency.to_ascii_uppercase()
    );
    let mut vars = Map::new();
    vars.insert(
        "invoiceNumber".to_string(),
        Value::String(invoice_number.to_string()),
    );
    vars.insert("invoiceDate".to_string(), Value::String(invoice_date));
    vars.insert("amount".to_string(), Value::String(amount));
    if let Some(desc) = &details.description {
        vars.insert("description".to_string(), Value::String(desc.clone()));
    }
    if let Some(pdf) = &details.invoice_pdf {
        vars.insert("invoicePdfUrl".to_string(), Value::String(pdf.clone()));
    }
    let trimmed_base = dashboard_url.trim_end_matches('/');
    if let Some(pid) = project_id {
        if !trimmed_base.is_empty() {
            vars.insert(
                "dashboardLink".to_string(),
                Value::String(format!("{trimmed_base}/dashboard/{pid}/settings/billing")),
            );
            vars.insert(
                "usageLink".to_string(),
                Value::String(format!(
                    "{trimmed_base}/dashboard/{pid}/settings/usage-history"
                )),
            );
        }
    }

    let subject = format!("Invoice #{invoice_number} from OneUptime");
    let mut sent = 0;
    for recipient in &recipients {
        match mailer
            .send_template(recipient, &subject, "Invoice.hbs", vars.clone(), project_id)
            .await
        {
            Ok(()) => sent += 1,
            Err(err) => {
                let id = &details.id;
                tracing::error!("Failed to send invoice email for {id} to {recipient}: {err}");
            }
        }
    }
    sent
}

/// Structured marketing event emitted by Stripe webhooks (`BillingMarketingEvents.ts`).
#[derive(Debug, Clone, PartialEq)]
pub enum BillingMarketingEvent {
    /// `invoice.paid` conversion event.
    InvoicePaid {
        /// Project ID if mapped from Stripe customer.
        project_id: Option<Uuid>,
        /// Stripe invoice ID.
        invoice_id: String,
        /// Stripe customer ID.
        customer_id: String,
        /// Amount paid in major currency units.
        amount: f64,
        /// Lowercase currency code.
        currency: String,
    },
    /// `customer.subscription.deleted` or `customer.subscription.updated` into `unpaid`/`incomplete_expired`.
    SubscriptionEnded {
        /// Project ID if mapped from Stripe customer.
        project_id: Option<Uuid>,
        /// Stripe subscription ID.
        subscription_id: String,
        /// Terminal Stripe status.
        status: String,
        /// Reason (`payment_failed` or `canceled`).
        reason: String,
    },
}

/// Sink receiving billing marketing events in the background (never fails the webhook).
#[async_trait]
pub trait MarketingEventSink: Send + Sync + fmt::Debug {
    /// Records one marketing event.
    async fn record(&self, event: BillingMarketingEvent);

    /// Reports a verified Stripe webhook event (`BillingMarketingEvents.report`).
    async fn report_stripe_webhook(
        &self,
        event: &StripeWebhookEvent,
        event_created: Option<i64>,
        project_id: Option<Uuid>,
    ) {
        let _ = event_created;
        if let Some(derived) = derive_marketing_event(event, project_id) {
            self.record(derived).await;
        }
    }
}

/// Default sink logging marketing events via `tracing`.
#[derive(Debug, Default, Clone, Copy)]
pub struct LoggingMarketingEventSink;

#[async_trait]
impl MarketingEventSink for LoggingMarketingEventSink {
    async fn record(&self, event: BillingMarketingEvent) {
        tracing::info!(?event, "Recorded billing marketing event");
    }
}

/// Returns whether a `customer.subscription.updated` event just transitioned a subscription
/// into a non-billing terminal status (`BillingMarketingEvents.hasJustStoppedBilling`).
pub fn has_just_stopped_billing(event: &StripeWebhookEvent) -> bool {
    let status = event.data["object"]["status"].as_str().unwrap_or_default();
    let prev = event.data["previous_attributes"]["status"].as_str();
    matches!(status, "unpaid" | "incomplete_expired")
        && prev.is_some_and(|p| !matches!(p, "canceled" | "unpaid" | "incomplete_expired"))
}

fn stripe_customer_id(val: &Value) -> Option<String> {
    val.as_str()
        .or_else(|| val["id"].as_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Production [`MarketingEventSink`] implementing Node's `BillingMarketingEvents`:
/// emits `server/first_payment` & `server/subscription_ended` to PostHog, queues outbound
/// `MarketingEvent` webhooks, and sends GA4 Measurement Protocol `purchase` conversions on
/// trial-ending first payments (`#14695`, `#15568`).
pub struct SaasBillingMarketingSink {
    pool: PgPool,
    plans: SubscriptionPlans,
    stripe: Option<Arc<StripeBillingProvider>>,
    analytics: Arc<SaasAnalytics>,
}

impl fmt::Debug for SaasBillingMarketingSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaasBillingMarketingSink")
            .field("has_stripe", &self.stripe.is_some())
            .finish_non_exhaustive()
    }
}

impl SaasBillingMarketingSink {
    /// Creates a new [`SaasBillingMarketingSink`].
    pub fn new(
        pool: PgPool,
        plans: SubscriptionPlans,
        stripe: Option<Arc<StripeBillingProvider>>,
        analytics: Arc<SaasAnalytics>,
    ) -> Self {
        Self {
            pool,
            plans,
            stripe,
            analytics,
        }
    }
}

#[async_trait]
impl MarketingEventSink for SaasBillingMarketingSink {
    async fn record(&self, event: BillingMarketingEvent) {
        tracing::info!(?event, "Recorded billing marketing event");
    }

    async fn report_stripe_webhook(
        &self,
        event: &StripeWebhookEvent,
        event_created: Option<i64>,
        _project_id: Option<Uuid>,
    ) {
        let obj = &event.data["object"];
        let fallback_ts = event_created.unwrap_or_else(|| Utc::now().timestamp());
        match event.event_type.as_str() {
            "invoice.paid" => {
                let (Some(invoice_id), Some(customer_id)) = (
                    obj["id"].as_str().filter(|s| !s.is_empty()),
                    stripe_customer_id(&obj["customer"]),
                ) else {
                    return;
                };
                let amount_paid_minor = obj["amount_paid"].as_i64().unwrap_or(0);
                if amount_paid_minor <= 0 {
                    return;
                }
                let paid_invoices = match self.stripe.as_deref() {
                    Some(stripe) => match stripe.list_paid_invoices(&customer_id).await {
                        Ok(list) => list,
                        Err(err) => {
                            tracing::error!(
                                event_id = %event.id,
                                error = %err,
                                "MarketingEvent: could not read Stripe invoices for first_payment"
                            );
                            return;
                        }
                    },
                    None => Vec::new(),
                };
                let paid_ts = obj["status_transitions"]["paid_at"]
                    .as_i64()
                    .unwrap_or(fallback_ts);
                let paid_at = DateTime::from_timestamp(paid_ts, 0).unwrap_or_else(Utc::now);
                let report = BillingInvoicePaidReport {
                    invoice_id: invoice_id.to_string(),
                    customer_id,
                    amount_paid_minor,
                    currency: obj["currency"].as_str().unwrap_or("usd").to_string(),
                    billing_reason: obj["billing_reason"].as_str().map(ToString::to_string),
                    invoice_created: obj["created"].as_i64().unwrap_or(fallback_ts),
                    paid_at,
                    customer_paid_invoices: paid_invoices,
                };
                self.analytics
                    .report_billing_first_payment(&self.pool, &self.plans, &report)
                    .await;
            }
            "customer.subscription.deleted" | "customer.subscription.updated"
                if event.event_type == "customer.subscription.deleted"
                    || has_just_stopped_billing(event) =>
            {
                let (Some(subscription_id), Some(customer_id)) = (
                    obj["id"].as_str().filter(|s| !s.is_empty()),
                    stripe_customer_id(&obj["customer"]),
                ) else {
                    return;
                };
                let (was_replaced, paid_invoices) = match self.stripe.as_deref() {
                    Some(stripe) => {
                        let replaced = match stripe
                            .was_subscription_replaced(&customer_id, subscription_id)
                            .await
                        {
                            Ok(flag) => flag,
                            Err(err) => {
                                tracing::error!(
                                    event_id = %event.id,
                                    error = %err,
                                    "MarketingEvent: could not read Stripe subscriptions for subscription_ended"
                                );
                                return;
                            }
                        };
                        let invoices = match stripe.list_paid_invoices(&customer_id).await {
                            Ok(list) => list,
                            Err(err) => {
                                tracing::error!(
                                    event_id = %event.id,
                                    error = %err,
                                    "MarketingEvent: could not read Stripe invoices for subscription_ended"
                                );
                                return;
                            }
                        };
                        (replaced, invoices)
                    }
                    None => (false, Vec::new()),
                };
                let plan_price_ids = obj["items"]["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|item| item["price"]["id"].as_str().map(ToString::to_string))
                    .collect();
                let ended_ts = if event.event_type == "customer.subscription.deleted" {
                    obj["ended_at"]
                        .as_i64()
                        .or_else(|| obj["canceled_at"].as_i64())
                        .unwrap_or(fallback_ts)
                } else {
                    fallback_ts
                };
                let ended_at = DateTime::from_timestamp(ended_ts, 0).unwrap_or_else(Utc::now);
                let trial_ends_at = obj["trial_end"]
                    .as_i64()
                    .and_then(|ts| DateTime::from_timestamp(ts, 0));
                let report = BillingSubscriptionEndedReport {
                    subscription_id: subscription_id.to_string(),
                    customer_id,
                    status: obj["status"].as_str().unwrap_or_default().to_string(),
                    cancellation_reason: obj["cancellation_details"]["reason"]
                        .as_str()
                        .map(ToString::to_string),
                    plan_price_ids,
                    currency: obj["currency"].as_str().map(ToString::to_string),
                    trial_ends_at,
                    ended_at,
                    was_replaced,
                    customer_paid_invoices: paid_invoices,
                };
                self.analytics
                    .report_billing_subscription_ended(&self.pool, &self.plans, &report)
                    .await;
            }
            _ => {}
        }
    }
}

/// Derives a [`BillingMarketingEvent`] from a Stripe webhook event when applicable.
pub fn derive_marketing_event(
    event: &StripeWebhookEvent,
    project_id: Option<Uuid>,
) -> Option<BillingMarketingEvent> {
    let obj = &event.data["object"];
    match event.event_type.as_str() {
        "invoice.paid" => {
            let invoice_id = obj["id"].as_str()?.to_string();
            let customer_id = obj["customer"].as_str().unwrap_or_default().to_string();
            let amount_minor = obj["amount_paid"]
                .as_i64()
                .or_else(|| obj["amount_due"].as_i64())
                .unwrap_or(0);
            let currency = obj["currency"]
                .as_str()
                .unwrap_or("usd")
                .to_ascii_lowercase();
            Some(BillingMarketingEvent::InvoicePaid {
                project_id,
                invoice_id,
                customer_id,
                amount: amount_in_major_units(amount_minor, &currency),
                currency,
            })
        }
        "customer.subscription.deleted" => {
            let subscription_id = obj["id"].as_str()?.to_string();
            let status = obj["status"].as_str().unwrap_or("canceled").to_string();
            let reason = if status == "unpaid" {
                "payment_failed"
            } else {
                "canceled"
            }
            .to_string();
            Some(BillingMarketingEvent::SubscriptionEnded {
                project_id,
                subscription_id,
                status,
                reason,
            })
        }
        "customer.subscription.updated" => {
            let status = obj["status"].as_str()?;
            if !matches!(status, "unpaid" | "incomplete_expired") {
                return None;
            }
            let subscription_id = obj["id"].as_str()?.to_string();
            Some(BillingMarketingEvent::SubscriptionEnded {
                project_id,
                subscription_id,
                status: status.to_string(),
                reason: "payment_failed".to_string(),
            })
        }
        _ => None,
    }
}

// ============================================================================
// EnterpriseBillingProvider (Stripe + Cloud Marketplace + Invoice Emailing)
// ============================================================================

/// Enterprise [`BillingProvider`] composing [`StripeBillingProvider`],
/// [`PgMarketplaceStore`] (for cloud marketplace balance recharges: AI & SMS/Call),
/// and [`BillingMailer`] (for prepaid invoice emails when `sendInvoicesByEmail` is enabled).
pub struct EnterpriseBillingProvider {
    stripe: Arc<StripeBillingProvider>,
    marketplace: Arc<PgMarketplaceStore>,
    pool: PgPool,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
}

impl fmt::Debug for EnterpriseBillingProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnterpriseBillingProvider")
            .field("has_mailer", &self.mailer.is_some())
            .finish_non_exhaustive()
    }
}

impl EnterpriseBillingProvider {
    /// Creates a new [`EnterpriseBillingProvider`].
    pub fn new(
        stripe: Arc<StripeBillingProvider>,
        pool: PgPool,
        mailer: Option<Arc<dyn BillingMailer>>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        let marketplace = Arc::new(PgMarketplaceStore::new(pool.clone()));
        Self {
            stripe,
            marketplace,
            pool,
            mailer,
            dashboard_url: dashboard_url.into(),
        }
    }
}

#[async_trait]
impl BillingProvider for EnterpriseBillingProvider {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        self.stripe.create_customer(customer).await
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        self.stripe.subscribe_to_plan(request).await
    }

    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<ou_billing::MeteredSubscription, BillingError> {
        self.stripe.subscribe_to_metered_plan(request).await
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        self.stripe.is_promo_code_valid(promo_code).await
    }

    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.stripe
            .change_plan(subscription_id, current_items, new_plan_price_id)
            .await
    }

    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        price_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .change_quantity(subscription_id, quantity, price_id)
            .await
    }

    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        self.stripe
            .add_or_update_metered_pricing(subscription_id, plan, quantity, options)
            .await
    }

    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError> {
        self.stripe.pay_invoice(invoice_id).await
    }

    async fn pay_invoice_with_options(
        &self,
        customer_id: &str,
        invoice_id: &str,
        can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.stripe
            .pay_invoice_with_options(customer_id, invoice_id, can_surface_authentication_prompt)
            .await
    }

    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        self.stripe
            .extend_trial(subscription_id, trial_days, now_unix_secs)
            .await
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.stripe.cancel_subscription(subscription_id).await
    }

    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        self.stripe.get_customer_balance(customer_id).await
    }

    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        self.stripe.get_subscription_items(subscription_id).await
    }

    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.stripe.get_subscription(subscription_id).await
    }

    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError> {
        self.stripe.get_subscription_status(subscription_id).await
    }

    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        self.stripe
            .list_subscription_statuses(starting_after, limit)
            .await
    }

    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError> {
        self.stripe.get_payment_methods(customer_id).await
    }

    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.stripe.has_payment_methods(customer_id).await
    }

    async fn metered_billing_start(
        &self,
        customer_id: &str,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        self.stripe.metered_billing_start(customer_id, now).await
    }

    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .set_default_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .make_payment_method_default(customer_id, payment_method_id)
            .await
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError> {
        self.stripe
            .sync_subscription_payment_methods_with_customer_default(customer_id)
            .await
    }

    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError> {
        self.stripe
            .delete_payment_method(customer_id, payment_method_id)
            .await
    }

    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError> {
        self.stripe.get_setup_intent_secret(customer_id).await
    }

    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        self.stripe.get_invoices(customer_id).await
    }

    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.stripe.get_invoice(customer_id, invoice_id).await
    }

    async fn get_payment_intent(
        &self,
        payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        self.stripe.get_payment_intent(payment_intent_id).await
    }

    async fn should_send_invoices_by_email(&self, customer_id: &str) -> Result<bool, BillingError> {
        self.stripe.should_send_invoices_by_email(customer_id).await
    }

    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        self.stripe.void_invoice(invoice_id).await
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.stripe
            .generate_invoice_and_charge_customer(charge)
            .await
    }

    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        let invoice_id = self.stripe.create_and_pay_prepaid_invoice(charge).await?;
        if let (Some(opts), Some(mailer)) = (email, self.mailer.as_deref()) {
            if opts.send_invoice_by_email {
                match self.stripe.get_invoice_email_details(&invoice_id).await {
                    Ok(details) => {
                        let pid = opts.project_id.and_then(|s| Uuid::parse_str(s).ok());
                        let recipients: Vec<String> = opts
                            .recipient_emails
                            .iter()
                            .map(|s| (*s).to_string())
                            .collect();
                        let _ = send_invoice_email(
                            mailer,
                            &details,
                            &recipients,
                            pid,
                            &self.dashboard_url,
                            Utc::now(),
                        )
                        .await;
                    }
                    Err(err) => tracing::error!("Paid prepaid invoice {invoice_id} could not be fetched for emailing: {err}"),
                }
            }
        }
        Ok(())
    }

    async fn record_marketplace_balance_recharge(
        &self,
        recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<String, BillingError> {
        if !recharge.amount_in_usd.is_finite() || recharge.amount_in_usd <= 0.0 {
            return Err(BillingError::BadData("Invalid amount".to_string()));
        }
        let project_id = Uuid::parse_str(recharge.project_id)
            .map_err(|_| BillingError::BadData("Invalid project ID".to_string()))?;
        let row: Option<(Uuid, String, String)> = sqlx::query_as(
            r#"SELECT "_id", "marketplace", "status"
               FROM "MarketplaceSubscription"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| BillingError::Api(e.to_string()))?;

        let Some((sub_id, marketplace_raw, status)) = row else {
            return Err(BillingError::BadData(
                inactive_marketplace_purchase_message(None),
            ));
        };
        if status != "active" {
            return Err(BillingError::BadData(
                inactive_marketplace_purchase_message(Some(&marketplace_raw)),
            ));
        }
        let Some(kind) = parse_marketplace_kind(&marketplace_raw) else {
            return Err(BillingError::BadData(
                inactive_marketplace_purchase_message(Some(&marketplace_raw)),
            ));
        };
        let charge_id = self
            .marketplace
            .record_charge(
                sub_id,
                project_id,
                kind,
                recharge.balance_type.as_str(),
                recharge.amount_in_usd,
                recharge.is_automatic,
            )
            .await
            .map_err(BillingError::Api)?;
        Ok(charge_id.to_string())
    }

    async fn change_plan_full(
        &self,
        request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        self.stripe.change_plan_full(request).await
    }

    async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        self.stripe.extend_trial_to_date(request).await
    }

    async fn update_customer_business_details(
        &self,
        details: CustomerBusinessDetails<'_>,
    ) -> Result<(), BillingError> {
        self.stripe.update_customer_business_details(details).await
    }

    async fn create_coupon(
        &self,
        coupon: ResellerCouponRequest<'_>,
    ) -> Result<String, BillingError> {
        self.stripe.create_coupon(coupon).await
    }
}

// ============================================================================
// Pay-As-You-Go Service (Shared Valkey `billing-admission` Verdicts + CAS)
// ============================================================================

/// Pay-as-you-go authorization verdict stored in Valkey `billing-admission-{projectId}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaygVerdict {
    /// Free plan with a payment method on file.
    PaymentMethod,
    /// Paid subscription plan.
    PaidPlan,
    /// Redeemed reseller promo license.
    Reseller,
    /// Cloud marketplace billed project.
    Marketplace,
    /// Not authorized for pay-as-you-go usage.
    None,
}

impl PaygVerdict {
    /// Wire value stored in Valkey (`PayAsYouGoBillingService.ts`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PaymentMethod => "payment-method",
            Self::PaidPlan => "paid-plan",
            Self::Reseller => "reseller",
            Self::Marketplace => "marketplace",
            Self::None => "none",
        }
    }

    /// Parses a stored Valkey verdict word.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "payment-method" => Some(Self::PaymentMethod),
            "paid-plan" => Some(Self::PaidPlan),
            "reseller" => Some(Self::Reseller),
            "marketplace" => Some(Self::Marketplace),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    /// Whether the verdict authorizes usage charges.
    pub fn is_allowed(self) -> bool {
        !matches!(self, Self::None)
    }
}

/// Shared PostgreSQL + Valkey pay-as-you-go eligibility service (`PayAsYouGoBillingService.ts`).
#[derive(Clone)]
pub struct PgPayAsYouGoService {
    store: Arc<PgBillingStore>,
    cache: Option<Arc<dyn CacheBackend>>,
    plans: SubscriptionPlans,
}

impl fmt::Debug for PgPayAsYouGoService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgPayAsYouGoService")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl PgPayAsYouGoService {
    /// Creates a new [`PgPayAsYouGoService`].
    pub fn new(
        store: Arc<PgBillingStore>,
        cache: Option<Arc<dyn CacheBackend>>,
        plans: SubscriptionPlans,
    ) -> Self {
        Self {
            store,
            cache,
            plans,
        }
    }

    /// Node's GlobalCache key for a project's verdict (`billing-admission-<projectId>`).
    pub fn verdict_key(project_id: Uuid) -> String {
        format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}")
    }

    /// Node's GlobalCache key for a project's generation (`billing-admission-<projectId>-generation`).
    pub fn generation_key(project_id: Uuid) -> String {
        format!("{BILLING_ADMISSION_NAMESPACE}-{project_id}-generation")
    }

    async fn read_generation(&self, project_id: Uuid) -> u64 {
        let Some(cache) = self.cache.as_ref() else {
            return 0;
        };
        cache
            .get(&Self::generation_key(project_id))
            .await
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
    }

    /// Invalidates cached pay-as-you-go answers for `project_id` by bumping the generation
    /// counter and deleting the verdict key (never throws).
    pub async fn invalidate(&self, project_id: Uuid) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        let gen_key = Self::generation_key(project_id);
        let ttl = Duration::from_secs(ADMISSION_GENERATION_TTL_SECS);
        if let Some(valkey) = cache.as_valkey() {
            let _ = valkey.increment_by_with_expiry(&gen_key, 1, ttl).await;
        } else {
            let next = self.read_generation(project_id).await.saturating_add(1);
            let _ = cache.set(&gen_key, next.to_string(), ttl).await;
        }
        let _ = cache.delete(&Self::verdict_key(project_id)).await;
    }

    /// Compare-and-sets `Project.paymentProviderHasPaymentMethod` and
    /// `Project.paymentProviderPaymentMethodReadAt` only when no newer read was recorded.
    pub async fn keep_payment_method(
        &self,
        project_id: Uuid,
        has_payment_method: bool,
        read_started_at: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = $2,
                   "paymentProviderPaymentMethodReadAt" = $3
               WHERE _id = $1
                 AND "deletedAt" IS NULL
                 AND (
                     "paymentProviderPaymentMethodReadAt" IS NULL
                     OR "paymentProviderPaymentMethodReadAt" < $3
                 )"#,
        )
        .bind(project_id)
        .bind(has_payment_method)
        .bind(read_started_at)
        .execute(&self.store.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Re-reads whether `customer_id` has a payment method at `provider`, CAS-stores it on
    /// the project, and invalidates Valkey `billing-admission` (`refreshKeptPaymentMethod`).
    pub async fn refresh_kept_payment_method(
        &self,
        customer_id: &str,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let Some(project_id) = self
            .store
            .find_project_by_customer_id(customer_id)
            .await
            .map_err(billing_err_str)?
        else {
            return Ok(false);
        };
        let has_pm = provider
            .has_payment_methods(customer_id)
            .await
            .map_err(billing_err_str)?;
        self.keep_payment_method(project_id, has_pm, now)
            .await
            .map_err(billing_err_str)?;
        self.invalidate(project_id).await;
        Ok(true)
    }

    /// Evaluates the pay-as-you-go verdict for `project_id`, reading/writing the shared
    /// Valkey `billing-admission` cache under generation-guarded semantics.
    pub async fn evaluate_verdict(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        use_cache: bool,
        now: DateTime<Utc>,
    ) -> Result<PaygVerdict, String> {
        if !is_billing_enabled {
            return Ok(PaygVerdict::PaidPlan);
        }
        let gen_before = self.read_generation(project_id).await;
        if use_cache {
            if let Some(cache) = self.cache.as_ref() {
                if let Ok(Some(raw)) = cache.get(&Self::verdict_key(project_id)).await {
                    if let Some(verdict) = parse_cached_verdict(&raw, gen_before) {
                        return Ok(verdict);
                    }
                }
            }
        }

        let verdict = self
            .compute_verdict(project_id, provider, use_cache, now)
            .await?;

        if let Some(cache) = self.cache.as_ref() {
            let gen_after = self.read_generation(project_id).await;
            if gen_after == gen_before {
                let ttl = if verdict.is_allowed() {
                    Duration::from_secs(ADMISSION_APPROVAL_TTL_SECS)
                } else {
                    Duration::from_secs(ADMISSION_DENIAL_TTL_SECS)
                };
                let encoded = format!("{}|{gen_before}", verdict.as_str());
                let _ = cache
                    .set(&Self::verdict_key(project_id), encoded, ttl)
                    .await;
            }
        }
        Ok(verdict)
    }

    async fn compute_verdict(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
        trust_kept_payment_method: bool,
        now: DateTime<Utc>,
    ) -> Result<PaygVerdict, String> {
        type SetupRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<DateTime<Utc>>,
            Option<String>,
            Option<Uuid>,
            Option<Uuid>,
        );
        let row: Option<SetupRow> = sqlx::query_as(
            r#"SELECT "paymentProviderPlanId", "paymentProviderCustomerId",
                      "paymentProviderSubscriptionStatus", "paymentProviderHasPaymentMethod",
                      "paymentProviderPaymentMethodReadAt", "billingMarketplace",
                      "resellerId", "resellerPlanId"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(billing_err_str)?;

        let Some((
            plan_id,
            customer_id,
            _sub_status,
            kept_has_pm,
            kept_read_at,
            billing_marketplace,
            reseller_id,
            reseller_plan_id,
        )) = row
        else {
            return Ok(PaygVerdict::None);
        };

        if billing_marketplace.is_some() {
            return Ok(PaygVerdict::Marketplace);
        }

        if let (Some(rid), Some(_)) = (reseller_id, reseller_plan_id) {
            let redeemed: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT _id FROM "PromoCode"
                   WHERE "projectId" = $1 AND "resellerId" = $2
                     AND "isPromoCodeUsed" = true AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(rid)
            .fetch_optional(&self.store.pool)
            .await
            .map_err(billing_err_str)?;
            if redeemed.is_some() {
                return Ok(PaygVerdict::Reseller);
            }
        }

        if let Some(pid_str) = plan_id.as_deref().filter(|s| !s.is_empty()) {
            if let Some(plan) = self.plans.by_id(pid_str) {
                if !self.plans.is_free_plan(pid_str) && plan.name() != "Free" {
                    return Ok(PaygVerdict::PaidPlan);
                }
            }
        }

        if trust_kept_payment_method {
            if let (Some(has_pm), Some(read_at)) = (kept_has_pm, kept_read_at) {
                if now.signed_duration_since(read_at).num_seconds()
                    <= KEPT_PAYMENT_METHOD_MAX_AGE_SECS
                {
                    return Ok(if has_pm {
                        PaygVerdict::PaymentMethod
                    } else {
                        PaygVerdict::None
                    });
                }
            }
        }

        if let (Some(cid), Some(prov)) = (customer_id.as_deref(), provider) {
            let has_pm = prov
                .has_payment_methods(cid)
                .await
                .map_err(billing_err_str)?;
            let _ = self.keep_payment_method(project_id, has_pm, now).await;
            return Ok(if has_pm {
                PaygVerdict::PaymentMethod
            } else {
                PaygVerdict::None
            });
        }

        if kept_has_pm == Some(true) {
            return Ok(PaygVerdict::PaymentMethod);
        }
        let method_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.store.pool)
        .await
        .map_err(billing_err_str)?;
        Ok(if method_count > 0 {
            PaygVerdict::PaymentMethod
        } else {
            PaygVerdict::None
        })
    }

    /// User-facing pay-as-you-go check (`PayAsYouGoBillingService.canUsePayAsYouGo`).
    pub async fn can_use_pay_as_you_go(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let verdict = self
            .evaluate_verdict(project_id, is_billing_enabled, provider, false, now)
            .await?;
        Ok(verdict.is_allowed())
    }

    /// When `project_id`'s telemetry starts to be billed, or none when all of it is
    /// (`getTelemetryBillingStartDate`): the first whole UTC day after its first
    /// authorized billing pass, since a day's usage cannot be told apart by the hour. The
    /// payment provider is asked for that moment once, and it is kept on the project. An
    /// agreement - a reseller's, a cloud marketplace's, or a plan paid by invoice - bills
    /// all of it.
    pub async fn telemetry_billing_start(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<Option<DateTime<Utc>>, String> {
        let verdict = self
            .evaluate_verdict(project_id, true, Some(provider), true, now)
            .await?;
        if matches!(verdict, PaygVerdict::Reseller | PaygVerdict::Marketplace) {
            return Ok(None);
        }
        type SetupRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<DateTime<Utc>>,
        );
        let setup: Option<SetupRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "paymentProviderPlanId",
                      "paymentProviderSubscriptionId", "meteredBillingStartsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(billing_err_str)?;
        let Some((Some(customer_id), plan_id, subscription_id, kept)) = setup else {
            return Err(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string());
        };
        if self
            .is_paid_by_invoice(&customer_id, plan_id, subscription_id, provider)
            .await?
        {
            return Ok(None);
        }
        let started = match kept {
            Some(kept) => kept,
            None => {
                let started = provider
                    .metered_billing_start(&customer_id, now)
                    .await
                    .map_err(billing_err_str)?;
                self.keep_metered_billing_start(project_id, started)
                    .await
                    .map_err(billing_err_str)?
            }
        };
        let next_day = started.date_naive() + ChronoDuration::days(1);
        Ok(Some(next_day.and_time(NaiveTime::MIN).and_utc()))
    }

    /// Keeps when a project's metered usage starts to be billed, once: the moment kept,
    /// which is another report's when two asked at the same time.
    async fn keep_metered_billing_start(
        &self,
        project_id: Uuid,
        started: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, sqlx::Error> {
        sqlx::query_scalar(
            r#"UPDATE "Project"
               SET "meteredBillingStartsAt" = COALESCE("meteredBillingStartsAt", $2)
               WHERE _id = $1
               RETURNING "meteredBillingStartsAt""#,
        )
        .bind(project_id)
        .bind(started)
        .fetch_one(&self.store.pool)
        .await
    }

    /// Whether a paid plan's own subscription, billed to the project's own customer, is
    /// active and collected by invoice (`hasInvoiceAgreement`): its contract bills its
    /// usage already.
    async fn is_paid_by_invoice(
        &self,
        customer_id: &str,
        plan_id: Option<String>,
        subscription_id: Option<String>,
        provider: &dyn BillingProvider,
    ) -> Result<bool, String> {
        let (Some(plan_id), Some(subscription_id)) = (plan_id, subscription_id) else {
            return Ok(false);
        };
        let is_paid = self
            .plans
            .by_id(&plan_id)
            .is_some_and(|plan| !self.plans.is_free_plan(&plan_id) && plan.name() != "Free");
        if !is_paid {
            return Ok(false);
        }
        let subscription = provider
            .get_subscription(&subscription_id)
            .await
            .map_err(billing_err_str)?;
        Ok(subscription.customer_id == customer_id
            && subscription.collection_method.as_deref() == Some("send_invoice")
            && subscription.status == "active")
    }

    /// Live pay-as-you-go check minting a [`LiveUsageAuthorization`] token when allowed.
    pub async fn authorize_usage_now(
        &self,
        project_id: Uuid,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<Option<LiveUsageAuthorization>, String> {
        let allowed = self
            .can_use_pay_as_you_go(project_id, is_billing_enabled, provider, now)
            .await?;
        Ok(allowed
            .then(|| LiveUsageAuthorization::new(project_id.to_string(), now.timestamp_millis())))
    }
}

/// [`MeteredPaymentCheck`] implementation backed by [`PgPayAsYouGoService`].
#[derive(Debug)]
pub struct PgMeteredPaymentCheck<'a> {
    payg: &'a PgPayAsYouGoService,
    provider: &'a dyn BillingProvider,
    now: DateTime<Utc>,
}

impl<'a> PgMeteredPaymentCheck<'a> {
    /// Creates a new metered payment check.
    pub fn new(
        payg: &'a PgPayAsYouGoService,
        provider: &'a dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            payg,
            provider,
            now,
        }
    }
}

#[async_trait]
impl MeteredPaymentCheck for PgMeteredPaymentCheck<'_> {
    async fn require_metered_subscription_payment(
        &self,
        customer_id: &str,
        live_authorization: Option<&LiveUsageAuthorization>,
    ) -> Result<(), BillingError> {
        let Some(project_id) = self
            .payg
            .store
            .find_project_by_customer_id(customer_id)
            .await
            .map_err(|e| BillingError::Api(e.to_string()))?
        else {
            return Err(BillingError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ));
        };
        if let Some(auth) = live_authorization {
            if auth.project_id() == project_id.to_string()
                && self
                    .now
                    .timestamp_millis()
                    .saturating_sub(auth.decided_at_ms())
                    <= 60_000
            {
                return Ok(());
            }
        }
        let allowed = self
            .payg
            .can_use_pay_as_you_go(project_id, true, Some(self.provider), self.now)
            .await
            .map_err(BillingError::Api)?;
        if allowed {
            Ok(())
        } else {
            Err(BillingError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ))
        }
    }
}

// ============================================================================
// Core Store DTOs & Pass Cursors
// ============================================================================

/// Billing columns read from `"Project"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectBillingRecord {
    /// Project `_id`.
    pub project_id: Uuid,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: Option<String>,
    /// `"paymentProviderPlanId"`.
    pub plan_id: Option<String>,
    /// `"planName"`.
    pub plan_name: Option<String>,
    /// `"paymentProviderSubscriptionId"`.
    pub subscription_id: Option<String>,
    /// `"paymentProviderSubscriptionStatus"`.
    pub subscription_status: Option<String>,
    /// `"paymentProviderSubscriptionSeats"`.
    pub subscription_seats: Option<i32>,
    /// `"paymentProviderHasPaymentMethod"`.
    pub has_payment_method: Option<bool>,
    /// `"billingMarketplace"`.
    pub billing_marketplace: Option<String>,
    /// `"trialEndsAt"`.
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// Stored row from `"BillingInvoice"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingInvoiceRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"projectId"`.
    pub project_id: Uuid,
    /// `amount`.
    pub amount: f64,
    /// `"currencyCode"`.
    pub currency_code: String,
    /// `"downloadableLink"`.
    pub downloadable_link: String,
    /// `status`.
    pub status: String,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: String,
    /// `"paymentProviderSubscriptionId"`.
    pub subscription_id: Option<String>,
    /// `"paymentProviderInvoiceId"`.
    pub invoice_id: String,
    /// `"invoiceDate"`.
    pub invoice_date: Option<DateTime<Utc>>,
    /// `"invoiceNumber"`.
    pub invoice_number: Option<String>,
}

/// Stored row from `"BillingPaymentMethod"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingPaymentMethodRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"projectId"`.
    pub project_id: Uuid,
    /// `"paymentMethodType"`.
    pub payment_method_type: String,
    /// `"paymentProviderPaymentMethodId"`.
    pub payment_method_id: String,
    /// `"paymentProviderCustomerId"`.
    pub customer_id: String,
    /// `"last4Digits"`.
    pub last4_digits: String,
    /// `"isDefault"`.
    pub is_default: bool,
}

/// Stored row from `"PromoCode"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PromoCodeRecord {
    /// `_id`.
    pub id: Uuid,
    /// `"promoCodeId"`.
    pub promo_code_id: String,
    /// `"planType"`.
    pub plan_type: Option<String>,
    /// `"isPromoCodeUsed"`.
    pub is_used: bool,
    /// `"projectId"`.
    pub project_id: Option<Uuid>,
}

/// Which subscription column on `"Project"` a sync targets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProjectSubscriptionKind {
    /// Flat-fee plan subscription (`paymentProviderSubscriptionId`).
    Plan,
    /// Metered usage subscription (`paymentProviderMeteredSubscriptionId`).
    Metered,
}

/// Summary of one [`PgBillingStore::sync_from_webhook_event`] run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SubscriptionSyncResult {
    /// Matching project subscriptions inspected.
    pub subscriptions_found: u64,
    /// Subscription status rows updated via CAS.
    pub statuses_written: u64,
}

/// Summary of a diff-based [`PgBillingStore::keep_invoices`] pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeepInvoicesSummary {
    /// New invoice rows inserted.
    pub inserted: u64,
    /// Existing invoice rows updated (columns differed).
    pub updated: u64,
    /// Stale or duplicate invoice rows soft-deleted.
    pub deleted: u64,
}

/// Persisted cursor state for `PaymentProvider:CheckSubscriptionStatus` in Valkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionStatusPassState {
    /// When the current pass began.
    pub started_at: DateTime<Utc>,
    /// Last Stripe subscription ID read (`starting_after` cursor).
    pub starting_after: Option<String>,
    /// When the pass finished (`None` while in progress).
    pub completed_at: Option<DateTime<Utc>>,
    /// Total subscriptions read across runs of this pass.
    pub subscriptions_read: u64,
    /// Total statuses written across runs of this pass.
    pub statuses_written: u64,
}

/// Persisted cursor state for `MeteredPlan:ReportTelemetryMeteredPlan` in Valkey.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeteredReportPassState {
    /// When the current pass began.
    pub started_at: DateTime<Utc>,
    /// Last project `_id` completed in order (`None` before the first page).
    pub after_project_id: Option<Uuid>,
    /// When the pass finished (`None` while in progress).
    pub completed_at: Option<DateTime<Utc>>,
    /// Projects processed across runs of this pass.
    pub projects_reported: u64,
}

fn billing_err_str(err: impl fmt::Display) -> String {
    err.to_string()
}

fn pg_billing_err(err: sqlx::Error) -> BillingError {
    BillingError::Api(err.to_string())
}

async fn release_optional_lock(semaphore: &Semaphore, held: Option<HeldLock>) {
    if let Some(lock) = held {
        let _ = semaphore.release(&lock).await;
    }
}

fn parse_cached_verdict(raw: &str, expected_gen: u64) -> Option<PaygVerdict> {
    let (verdict_str, gen_str) = raw.split_once('|')?;
    if gen_str.parse::<u64>().ok() != Some(expected_gen) {
        return None;
    }
    PaygVerdict::parse(verdict_str)
}

/// PostgreSQL store for Enterprise Billing tables.
#[derive(Clone)]
pub struct PgBillingStore {
    pool: PgPool,
    // Where the telemetry the metered report stages the usage of is.
    clickhouse: Option<ClickHouseClient>,
}

impl fmt::Debug for PgBillingStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PgBillingStore { .. }")
    }
}

type ProjectBillingRow = (
    Uuid,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<i32>,
    Option<bool>,
    Option<String>,
    Option<DateTime<Utc>>,
);

type InvoiceRow = (
    Uuid,
    Uuid,
    f64,
    String,
    String,
    String,
    String,
    Option<String>,
    String,
    Option<DateTime<Utc>>,
    Option<String>,
);

type PaymentMethodRow = (Uuid, Uuid, String, String, String, String, Option<bool>);

#[derive(Debug, Clone)]
struct MatchedProjectSubscription {
    project_id: Uuid,
    kind: ProjectSubscriptionKind,
    subscription_id: String,
    stored_status: Option<String>,
    customer_id: Option<String>,
}

impl PgBillingStore {
    /// Creates a new store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            clickhouse: None,
        }
    }

    /// The same store, its metered report staging the usage of the telemetry in `clickhouse`.
    pub fn with_clickhouse(mut self, clickhouse: Option<ClickHouseClient>) -> Self {
        self.clickhouse = clickhouse;
        self
    }

    /// Reads billing fields for `project_id` from `"Project"`.
    pub async fn get_project_billing(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingRecord>, sqlx::Error> {
        let row: Option<ProjectBillingRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderCustomerId", "paymentProviderPlanId", "planName",
                      "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                      "paymentProviderSubscriptionSeats", "paymentProviderHasPaymentMethod",
                      "billingMarketplace", "trialEndsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(row_to_project_billing))
    }

    /// Finds the owning project ID for a Stripe customer ID.
    pub async fn find_project_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Option<Uuid>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT _id FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(customer_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Reads `(project_id, financeAccountingEmail)` for a Stripe customer ID.
    pub async fn find_project_finance_email_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Option<(Uuid, Option<String>)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT _id, "financeAccountingEmail"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(customer_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Returns whether `project_id` may run pay-as-you-go work (DB-only fallback).
    pub async fn can_use_pay_as_you_go(&self, project_id: Uuid) -> Result<bool, sqlx::Error> {
        let Some(project) = self.get_project_billing(project_id).await? else {
            return Ok(false);
        };
        if project.has_payment_method == Some(true) || project.billing_marketplace.is_some() {
            return Ok(true);
        }
        let method_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(method_count > 0)
    }

    /// Returns the subset of `project_ids` currently served (`ProjectsServedAgain.readServed`).
    pub async fn read_served_projects(
        &self,
        project_ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, sqlx::Error> {
        if project_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT _id
               FROM "Project"
               WHERE _id = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND COALESCE("isBlocked", false) = false
                 AND (
                     "paymentProviderSubscriptionStatus" IS NULL
                     OR "paymentProviderSubscriptionStatus" = ANY($2::text[])
                 )
                 AND (
                     "paymentProviderMeteredSubscriptionStatus" IS NULL
                     OR "paymentProviderMeteredSubscriptionStatus" = ANY($2::text[])
                 )"#,
        )
        .bind(project_ids)
        .bind(ACTIVE_SUBSCRIPTION_STATUSES)
        .fetch_all(&self.pool)
        .await?;
        Ok(ids.into_iter().collect())
    }

    /// Makes `"MonitorProbe"."nextPingAt"` due immediately for any project in `project_ids`
    /// that transitioned from unserved to served (`ProjectsServedAgain.resume`).
    pub async fn resume_served_projects(
        &self,
        project_ids: &[Uuid],
        served_before: &HashSet<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let candidates: Vec<Uuid> = project_ids
            .iter()
            .copied()
            .filter(|pid| !served_before.contains(pid))
            .collect();
        if candidates.is_empty() {
            return Ok(0);
        }
        let served_now = self.read_served_projects(&candidates).await?;
        if served_now.is_empty() {
            return Ok(0);
        }
        let resumed_ids: Vec<Uuid> = served_now.into_iter().collect();
        let due_cutoff = now + ChronoDuration::minutes(2);
        let res = sqlx::query(
            r#"UPDATE "MonitorProbe"
               SET "nextPingAt" = $2, "updatedAt" = NOW()
               WHERE "projectId" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND ("nextPingAt" IS NULL OR "nextPingAt" > $3)"#,
        )
        .bind(&resumed_ids)
        .bind(now)
        .bind(due_cutoff)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Upserts a `"BillingPaymentMethod"` row and marks `"Project"."paymentProviderHasPaymentMethod"`.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_payment_method(
        &self,
        project_id: Uuid,
        customer_id: &str,
        payment_method_id: &str,
        method_type: &str,
        last4: &str,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<Uuid, sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BillingPaymentMethod"
               WHERE "paymentProviderPaymentMethodId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(payment_method_id)
        .fetch_optional(&self.pool)
        .await?;

        let id = match existing {
            Some(id) => {
                sqlx::query(
                    r#"UPDATE "BillingPaymentMethod"
                       SET "paymentMethodType" = $2, "last4Digits" = $3, "isDefault" = $4,
                           "updatedAt" = NOW()
                       WHERE _id = $1"#,
                )
                .bind(id)
                .bind(method_type)
                .bind(last4)
                .bind(is_default)
                .execute(&self.pool)
                .await?;
                id
            }
            None => {
                let id = Uuid::new_v4();
                sqlx::query(
                    r#"INSERT INTO "BillingPaymentMethod"
                       (_id, version, "projectId", "paymentMethodType",
                        "paymentProviderPaymentMethodId", "paymentProviderCustomerId",
                        "last4Digits", "isDefault")
                       VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(method_type)
                .bind(payment_method_id)
                .bind(customer_id)
                .bind(last4)
                .bind(is_default)
                .execute(&self.pool)
                .await?;
                id
            }
        };

        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = true,
                   "paymentProviderPaymentMethodReadAt" = $2,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(project_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Replaces all stored `"BillingPaymentMethod"` rows for `project_id` with `methods`.
    pub async fn replace_payment_methods(
        &self,
        project_id: Uuid,
        customer_id: &str,
        methods: &[PaymentMethod],
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "BillingPaymentMethod"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .execute(&self.pool)
        .await?;

        for method in methods {
            sqlx::query(
                r#"INSERT INTO "BillingPaymentMethod"
                   (_id, version, "projectId", "paymentMethodType",
                    "paymentProviderPaymentMethodId", "paymentProviderCustomerId",
                    "last4Digits", "isDefault")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&method.payment_method_type)
            .bind(&method.id)
            .bind(customer_id)
            .bind(&method.last4_digits)
            .bind(method.is_default)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    /// Soft-deletes a `"BillingPaymentMethod"` by Stripe payment method ID and updates the project's flag.
    pub async fn detach_payment_method(
        &self,
        payment_method_id: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let project_id: Option<Uuid> = sqlx::query_scalar(
            r#"UPDATE "BillingPaymentMethod"
               SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "paymentProviderPaymentMethodId" = $1 AND "deletedAt" IS NULL
               RETURNING "projectId""#,
        )
        .bind(payment_method_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(pid) = project_id else {
            return Ok(false);
        };
        let remaining: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_one(&self.pool)
        .await?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderHasPaymentMethod" = $2,
                   "paymentProviderPaymentMethodReadAt" = $3,
                   "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(pid)
        .bind(remaining > 0)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(true)
    }

    /// Lists active `"BillingPaymentMethod"` rows for `project_id`.
    pub async fn list_payment_methods(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<BillingPaymentMethodRecord>, sqlx::Error> {
        let rows: Vec<PaymentMethodRow> = sqlx::query_as(
            r#"SELECT _id, "projectId", "paymentMethodType", "paymentProviderPaymentMethodId",
                      "paymentProviderCustomerId", "last4Digits", "isDefault"
               FROM "BillingPaymentMethod"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|(id, pid, method_type, pm_id, cust_id, last4, is_def)| {
                BillingPaymentMethodRecord {
                    id,
                    project_id: pid,
                    payment_method_type: method_type,
                    payment_method_id: pm_id,
                    customer_id: cust_id,
                    last4_digits: last4,
                    is_default: is_def.unwrap_or(false),
                }
            })
            .collect())
    }

    /// Upserts a `"BillingInvoice"` row.
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_invoice(
        &self,
        project_id: Uuid,
        customer_id: &str,
        subscription_id: Option<&str>,
        invoice_id: &str,
        amount: f64,
        currency_code: &str,
        downloadable_link: &str,
        status: &str,
        invoice_date: Option<DateTime<Utc>>,
        invoice_number: Option<&str>,
    ) -> Result<Uuid, sqlx::Error> {
        let existing: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT _id FROM "BillingInvoice"
               WHERE "paymentProviderInvoiceId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(invoice_id)
        .fetch_optional(&self.pool)
        .await?;

        if let Some(id) = existing {
            sqlx::query(
                r#"UPDATE "BillingInvoice"
                   SET amount = ($2::float8)::numeric,
                       status = $3,
                       "downloadableLink" = $4,
                       "invoiceNumber" = COALESCE($5, "invoiceNumber"),
                       "updatedAt" = NOW()
                   WHERE _id = $1"#,
            )
            .bind(id)
            .bind(amount)
            .bind(status)
            .bind(downloadable_link)
            .bind(invoice_number)
            .execute(&self.pool)
            .await?;
            return Ok(id);
        }

        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "BillingInvoice"
               (_id, version, "projectId", amount, "currencyCode", "downloadableLink",
                status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber")
               VALUES ($1, 1, $2, ($3::float8)::numeric, $4, $5, $6, $7, $8, $9, $10, $11)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(amount)
        .bind(currency_code)
        .bind(downloadable_link)
        .bind(status)
        .bind(customer_id)
        .bind(subscription_id)
        .bind(invoice_id)
        .bind(invoice_date)
        .bind(invoice_number)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Diff-based invoice synchronization (`BillingInvoiceService.keepInvoices`):
    /// inserts missing invoices, updates only rows whose columns changed, and soft-deletes
    /// duplicates and invoices no longer listed by the provider.
    pub async fn keep_invoices(
        &self,
        project_id: Uuid,
        invoices: &[Invoice],
    ) -> Result<KeepInvoicesSummary, sqlx::Error> {
        let stored = self.list_invoices(project_id).await?;
        let mut stored_by_id: HashMap<String, BillingInvoiceRecord> = HashMap::new();
        let mut to_remove: Vec<Uuid> = Vec::new();
        for row in stored {
            if stored_by_id.contains_key(&row.invoice_id) {
                to_remove.push(row.id);
            } else {
                stored_by_id.insert(row.invoice_id.clone(), row);
            }
        }

        let mut summary = KeepInvoicesSummary::default();
        let mut listed: HashSet<&str> = HashSet::new();

        for inv in invoices {
            listed.insert(inv.id.as_str());
            let wanted_amount = inv.amount as f64;
            let wanted_sub = inv.subscription_id.as_deref().unwrap_or("");
            let wanted_number = inv.invoice_number.as_deref().unwrap_or("Unknown");
            match stored_by_id.get(&inv.id) {
                None => {
                    sqlx::query(
                        r#"INSERT INTO "BillingInvoice"
                           (_id, version, "projectId", amount, "currencyCode", "downloadableLink",
                            status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                            "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber")
                           VALUES ($1, 1, $2, ($3::float8)::numeric, $4, $5, $6, $7, $8, $9, $10, $11)"#,
                    )
                    .bind(Uuid::new_v4())
                    .bind(project_id)
                    .bind(wanted_amount)
                    .bind(&inv.currency_code)
                    .bind(&inv.downloadable_link)
                    .bind(&inv.status)
                    .bind(&inv.customer_id)
                    .bind(wanted_sub)
                    .bind(&inv.id)
                    .bind(inv.invoice_date)
                    .bind(wanted_number)
                    .execute(&self.pool)
                    .await?;
                    summary.inserted += 1;
                }
                Some(existing) => {
                    let stored_sub = existing.subscription_id.as_deref().unwrap_or("");
                    let stored_number = existing.invoice_number.as_deref().unwrap_or("");
                    let date_changed = existing.invoice_date.map(|d| d.timestamp_millis())
                        != Some(inv.invoice_date.timestamp_millis());
                    let changed = (existing.amount - wanted_amount).abs() > f64::EPSILON
                        || existing.currency_code != inv.currency_code
                        || existing.downloadable_link != inv.downloadable_link
                        || existing.status != inv.status
                        || existing.customer_id != inv.customer_id
                        || stored_sub != wanted_sub
                        || date_changed
                        || stored_number != wanted_number;
                    if changed {
                        sqlx::query(
                            r#"UPDATE "BillingInvoice"
                               SET amount = ($2::float8)::numeric,
                                   "currencyCode" = $3,
                                   "downloadableLink" = $4,
                                   status = $5,
                                   "paymentProviderCustomerId" = $6,
                                   "paymentProviderSubscriptionId" = $7,
                                   "invoiceDate" = $8,
                                   "invoiceNumber" = $9,
                                   "updatedAt" = NOW()
                               WHERE _id = $1"#,
                        )
                        .bind(existing.id)
                        .bind(wanted_amount)
                        .bind(&inv.currency_code)
                        .bind(&inv.downloadable_link)
                        .bind(&inv.status)
                        .bind(&inv.customer_id)
                        .bind(wanted_sub)
                        .bind(inv.invoice_date)
                        .bind(wanted_number)
                        .execute(&self.pool)
                        .await?;
                        summary.updated += 1;
                    }
                }
            }
        }

        for (inv_id, row) in &stored_by_id {
            if !listed.contains(inv_id.as_str()) {
                to_remove.push(row.id);
            }
        }
        if !to_remove.is_empty() {
            let res = sqlx::query(
                r#"UPDATE "BillingInvoice"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "projectId" = $1 AND _id = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(&to_remove)
            .execute(&self.pool)
            .await?;
            summary.deleted = res.rows_affected();
        }
        Ok(summary)
    }

    /// GlobalCache key for `billing-invoice-list-read-{projectId}`.
    pub fn invoice_list_read_key(project_id: Uuid) -> String {
        format!("{INVOICE_LIST_READ_NAMESPACE}-{project_id}")
    }

    /// Whether `project_id`'s invoice list was read within the last 5 minutes.
    pub async fn was_invoice_list_read_recently(
        cache: Option<&dyn CacheBackend>,
        project_id: Uuid,
    ) -> bool {
        let Some(cache) = cache else {
            return false;
        };
        cache
            .get(&Self::invoice_list_read_key(project_id))
            .await
            .ok()
            .flatten()
            .is_some()
    }

    /// Marks `project_id`'s invoice list as freshly read for 5 minutes (never throws).
    pub async fn remember_invoice_list_read(
        cache: Option<&dyn CacheBackend>,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) {
        if let Some(cache) = cache {
            let _ = cache
                .set(
                    &Self::invoice_list_read_key(project_id),
                    now.to_rfc3339(),
                    Duration::from_secs(INVOICE_LIST_FRESH_FOR_SECS),
                )
                .await;
        }
    }

    /// Forgets the 5-minute invoice list freshness marker (never throws).
    pub async fn forget_invoice_list_read(cache: Option<&dyn CacheBackend>, project_id: Uuid) {
        if let Some(cache) = cache {
            let _ = cache.delete(&Self::invoice_list_read_key(project_id)).await;
        }
    }

    /// Node's `BillingInvoiceService.refreshSubscriptionStatus`: locks under
    /// `mutex:BillingInoviceService.refreshSubscriptionStatus-{projectId}`, skips
    /// marketplace-billed projects, refreshes both subscription statuses, runs
    /// `ProjectsServedAgain`, and reactivates inactive subscriptions once all invoices are paid.
    pub async fn refresh_subscription_status(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        self.refresh_subscription_status_with_plans(
            project_id,
            provider,
            &SubscriptionPlans::default(),
            &BillingSettings::default(),
            semaphore,
            now,
        )
        .await
    }

    /// Like [`Self::refresh_subscription_status`], also reactivating canceled/expired
    /// subscriptions at Stripe via `change_plan_full` when `plans` resolves the project's
    /// plan and every invoice has been paid (`#14483` Finding 4, Node's `reactiveSubscription`).
    pub async fn refresh_subscription_status_with_plans(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        let lock_req = LockRequest {
            namespace: REFRESH_SUBSCRIPTION_LOCK_NAMESPACE.to_string(),
            key: project_id.to_string(),
            lock_timeout: Some(Duration::from_millis(15_000)),
            acquire_timeout: Some(Duration::from_millis(20_000)),
            ..LockRequest::default()
        };
        let held = semaphore.lock(lock_req).await.ok();

        let result = self
            .refresh_subscription_status_inner(project_id, provider, plans, billing_settings, now)
            .await;

        release_optional_lock(semaphore, held).await;
        result
    }

    async fn refresh_subscription_status_inner(
        &self,
        project_id: Uuid,
        provider: &dyn BillingProvider,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
        now: DateTime<Utc>,
    ) -> Result<(), BillingError> {
        type RefreshRow = (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i32>,
            Option<DateTime<Utc>>,
        );
        let row: Option<RefreshRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                      "paymentProviderMeteredSubscriptionId", "billingMarketplace",
                      "paymentProviderPlanId", "paymentProviderSubscriptionSeats",
                      "trialEndsAt"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_billing_err)?;

        let Some((
            customer_id,
            plan_sub_id,
            metered_sub_id,
            billing_marketplace,
            plan_id,
            stored_seats,
            trial_ends_at,
        )) = row
        else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        if billing_marketplace.is_some() {
            return Ok(());
        }
        let Some(cid) = customer_id.filter(|s| !s.is_empty()) else {
            return Err(BillingError::BadData(
                "Payment provider customer id not found.".to_string(),
            ));
        };

        let plan_status = match plan_sub_id.as_deref().filter(|s| !s.is_empty()) {
            Some(sub_id) => Some(provider.get_subscription_status(sub_id).await?),
            None => None,
        };
        let metered_status = match metered_sub_id.as_deref().filter(|s| !s.is_empty()) {
            Some(sub_id) => Some(provider.get_subscription_status(sub_id).await?),
            None => None,
        };

        let served_before = self
            .read_served_projects(&[project_id])
            .await
            .unwrap_or_default();
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = COALESCE($2, "paymentProviderSubscriptionStatus"),
                   "paymentProviderMeteredSubscriptionStatus" = COALESCE($3, "paymentProviderMeteredSubscriptionStatus"),
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(plan_status.as_ref().map(SubscriptionStatus::as_str))
        .bind(metered_status.as_ref().map(SubscriptionStatus::as_str))
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        let _ = self
            .resume_served_projects(&[project_id], &served_before, now)
            .await;

        let any_inactive = plan_status
            .as_ref()
            .is_some_and(|s| !is_subscription_status_active(s.as_str()))
            || metered_status
                .as_ref()
                .is_some_and(|s| !is_subscription_status_active(s.as_str()));
        if any_inactive {
            let invoices = provider.get_invoices(&cid).await?;
            let has_unpaid = invoices
                .iter()
                .any(|inv| matches!(inv.status.as_str(), "open" | "uncollectible"));
            if !has_unpaid {
                let served_before_reactivate = self
                    .read_served_projects(&[project_id])
                    .await
                    .unwrap_or_default();
                if let (Some(sub_id), Some(pid)) = (
                    plan_sub_id.as_deref().filter(|s| !s.is_empty()),
                    plan_id.as_deref().filter(|s| !s.is_empty()),
                ) {
                    if let Some(plan) = plans.by_id(pid) {
                        if let Err(err) = self
                            .reactivate_project_subscription(
                                project_id,
                                sub_id,
                                metered_sub_id.as_deref().filter(|s| !s.is_empty()),
                                plan,
                                plans.is_yearly_plan(pid),
                                stored_seats,
                                trial_ends_at,
                                provider,
                                billing_settings,
                                now,
                            )
                            .await
                        {
                            log_billing_error(&format!(
                                "refreshSubscriptionStatus project={project_id}: reactiveSubscription failed ({err}); marking active because all invoices are paid"
                            ));
                        }
                    }
                }
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionStatus" = CASE WHEN "paymentProviderSubscriptionId" IS NOT NULL THEN 'active' ELSE "paymentProviderSubscriptionStatus" END,
                           "paymentProviderMeteredSubscriptionStatus" = CASE WHEN "paymentProviderMeteredSubscriptionId" IS NOT NULL THEN 'active' ELSE "paymentProviderMeteredSubscriptionStatus" END,
                           "paymentFailedDate" = NULL,
                           "paymentSuccessDate" = $2,
                           "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .bind(now)
                .execute(&self.pool)
                .await
                .map_err(pg_billing_err)?;
                let _ = self
                    .resume_served_projects(&[project_id], &served_before_reactivate, now)
                    .await;
            }
        }
        Ok(())
    }

    /// Node's `ProjectService.reactiveSubscription` (`#14483` Finding 4): recreates finished
    /// flat-fee/metered subscriptions via `change_plan_full`, reads live statuses of the new
    /// subscriptions, and updates only the billing columns on `"Project"`.
    #[allow(clippy::too_many_arguments)]
    async fn reactivate_project_subscription(
        &self,
        project_id: Uuid,
        subscription_id: &str,
        metered_subscription_id: Option<&str>,
        plan: &SubscriptionPlan,
        is_yearly: bool,
        stored_seats: Option<i32>,
        trial_ends_at: Option<DateTime<Utc>>,
        provider: &dyn BillingProvider,
        billing_settings: &BillingSettings,
        now: DateTime<Utc>,
    ) -> Result<bool, BillingError> {
        let seats = match stored_seats.filter(|&s| s > 0) {
            Some(s) => u64::try_from(s).unwrap_or(1),
            None => {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_one(&self.pool)
                .await
                .map_err(pg_billing_err)?;
                u64::try_from(count.max(1)).unwrap_or(1)
            }
        };
        let metered_plans = build_initial_metered_plans(billing_settings);
        let pid_str = project_id.to_string();
        let outcome = provider
            .change_plan_full(ChangePlanRequest {
                project_id: &pid_str,
                subscription_id,
                metered_subscription_id,
                server_metered_plans: &metered_plans,
                new_plan: plan,
                quantity: seats,
                is_yearly,
                end_trial_at: trial_ends_at.filter(|dt| *dt > now),
                require_payment_method: true,
            })
            .await?;
        let flat_status = provider
            .get_subscription_status(&outcome.subscription_id)
            .await?;
        let metered_status = provider
            .get_subscription_status(&outcome.metered_subscription_id)
            .await?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionId" = $2,
                   "paymentProviderMeteredSubscriptionId" = $3,
                   "paymentProviderSubscriptionStatus" = $4,
                   "paymentProviderMeteredSubscriptionStatus" = $5,
                   "paymentProviderSubscriptionSeats" = $6,
                   "trialEndsAt" = $7,
                   "paymentFailedDate" = NULL,
                   "paymentSuccessDate" = $8,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&outcome.subscription_id)
        .bind(&outcome.metered_subscription_id)
        .bind(flat_status.as_str())
        .bind(metered_status.as_str())
        .bind(i32::try_from(seats).unwrap_or(i32::MAX))
        .bind(outcome.trial_ends_at)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        Ok(true)
    }

    /// Lists `"BillingInvoice"` rows for `project_id`.
    pub async fn list_invoices(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<BillingInvoiceRecord>, sqlx::Error> {
        let rows: Vec<InvoiceRow> = sqlx::query_as(
            r#"SELECT _id, "projectId", amount::float8, "currencyCode", "downloadableLink",
                      status, "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                      "paymentProviderInvoiceId", "invoiceDate", "invoiceNumber"
               FROM "BillingInvoice"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    pid,
                    amount,
                    currency_code,
                    downloadable_link,
                    status,
                    customer_id,
                    subscription_id,
                    invoice_id,
                    invoice_date,
                    invoice_number,
                )| BillingInvoiceRecord {
                    id,
                    project_id: pid,
                    amount,
                    currency_code,
                    downloadable_link,
                    status,
                    customer_id,
                    subscription_id,
                    invoice_id,
                    invoice_date,
                    invoice_number,
                },
            )
            .collect())
    }

    /// Looks up a `"PromoCode"` by its `"promoCodeId"`.
    pub async fn find_promo_code(
        &self,
        promo_code_id: &str,
    ) -> Result<Option<PromoCodeRecord>, sqlx::Error> {
        type PromoCodeRow = (Uuid, String, Option<String>, bool, Option<Uuid>);
        let row: Option<PromoCodeRow> = sqlx::query_as(
            r#"SELECT _id, "promoCodeId", "planType", "isPromoCodeUsed", "projectId"
               FROM "PromoCode"
               WHERE "promoCodeId" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(promo_code_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(
            |(id, code, plan_type, is_used, project_id)| PromoCodeRecord {
                id,
                promo_code_id: code,
                plan_type,
                is_used,
                project_id,
            },
        ))
    }

    /// Atomically marks an unused `"PromoCode"` as redeemed by `project_id`.
    pub async fn redeem_promo_code(
        &self,
        promo_code_id: &str,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "PromoCode"
               SET "isPromoCodeUsed" = true,
                   "promoCodeUsedAt" = $2,
                   "projectId" = $3,
                   "updatedAt" = NOW()
               WHERE "promoCodeId" = $1
                 AND "isPromoCodeUsed" = false
                 AND "deletedAt" IS NULL"#,
        )
        .bind(promo_code_id)
        .bind(now)
        .bind(project_id)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Updates a project's Stripe subscription status (primary or metered).
    pub async fn update_subscription_status_by_id(
        &self,
        subscription_id: &str,
        status: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let primary = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = $2,
                   "paymentFailedDate" = CASE WHEN $2 IN ('past_due', 'unpaid', 'incomplete_expired') THEN COALESCE("paymentFailedDate", $3) ELSE NULL END,
                   "paymentSuccessDate" = CASE WHEN $2 IN ('active', 'trialing') THEN $3 ELSE "paymentSuccessDate" END,
                   "updatedAt" = NOW()
               WHERE "paymentProviderSubscriptionId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(status)
        .bind(now)
        .execute(&self.pool)
        .await?;
        let metered = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderMeteredSubscriptionStatus" = $2,
                   "updatedAt" = NOW()
               WHERE "paymentProviderMeteredSubscriptionId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .bind(status)
        .execute(&self.pool)
        .await?;
        Ok(primary.rows_affected() + metered.rows_affected())
    }

    async fn find_project_subscriptions_by_sub_id(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<MatchedProjectSubscription>, sqlx::Error> {
        type SubRow = (Uuid, Option<String>, Option<String>);
        let plan_rows: Vec<SubRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderSubscriptionStatus", "paymentProviderCustomerId"
               FROM "Project"
               WHERE "paymentProviderSubscriptionId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .fetch_all(&self.pool)
        .await?;
        let metered_rows: Vec<SubRow> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderMeteredSubscriptionStatus", "paymentProviderCustomerId"
               FROM "Project"
               WHERE "paymentProviderMeteredSubscriptionId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(subscription_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(plan_rows.len() + metered_rows.len());
        for (project_id, stored_status, customer_id) in plan_rows {
            out.push(MatchedProjectSubscription {
                project_id,
                kind: ProjectSubscriptionKind::Plan,
                subscription_id: subscription_id.to_string(),
                stored_status,
                customer_id,
            });
        }
        for (project_id, stored_status, customer_id) in metered_rows {
            out.push(MatchedProjectSubscription {
                project_id,
                kind: ProjectSubscriptionKind::Metered,
                subscription_id: subscription_id.to_string(),
                stored_status,
                customer_id,
            });
        }
        Ok(out)
    }

    async fn find_project_subscriptions_by_customer_id(
        &self,
        customer_id: &str,
    ) -> Result<Vec<MatchedProjectSubscription>, sqlx::Error> {
        type CustRow = (
            Uuid,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        );
        let rows: Vec<CustRow> = sqlx::query_as(
            r#"SELECT _id,
                      "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionId", "paymentProviderMeteredSubscriptionStatus"
               FROM "Project"
               WHERE "paymentProviderCustomerId" = $1
                 AND "billingMarketplace" IS NULL
                 AND "deletedAt" IS NULL"#,
        )
        .bind(customer_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::new();
        for (pid, plan_id, plan_status, metered_id, metered_status) in rows {
            if let Some(sub_id) = plan_id.filter(|s| !s.is_empty()) {
                out.push(MatchedProjectSubscription {
                    project_id: pid,
                    kind: ProjectSubscriptionKind::Plan,
                    subscription_id: sub_id,
                    stored_status: plan_status,
                    customer_id: Some(customer_id.to_string()),
                });
            }
            if let Some(sub_id) = metered_id.filter(|s| !s.is_empty()) {
                out.push(MatchedProjectSubscription {
                    project_id: pid,
                    kind: ProjectSubscriptionKind::Metered,
                    subscription_id: sub_id,
                    stored_status: metered_status,
                    customer_id: Some(customer_id.to_string()),
                });
            }
        }
        Ok(out)
    }

    async fn write_subscription_status_cas(
        &self,
        sub: &MatchedProjectSubscription,
        new_status: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, sqlx::Error> {
        let served_before = if is_subscription_status_active(new_status) {
            Some(self.read_served_projects(&[sub.project_id]).await?)
        } else {
            None
        };
        let res = match sub.kind {
            ProjectSubscriptionKind::Plan => sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderSubscriptionStatus" = $4,
                       "paymentFailedDate" = CASE WHEN $4 IN ('past_due', 'unpaid', 'incomplete_expired') THEN COALESCE("paymentFailedDate", $5) ELSE NULL END,
                       "paymentSuccessDate" = CASE WHEN $4 IN ('active', 'trialing') THEN $5 ELSE "paymentSuccessDate" END,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "paymentProviderSubscriptionId" = $2
                     AND "paymentProviderSubscriptionStatus" IS NOT DISTINCT FROM $3
                     AND "billingMarketplace" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(sub.project_id)
            .bind(&sub.subscription_id)
            .bind(sub.stored_status.as_deref())
            .bind(new_status)
            .bind(now)
            .execute(&self.pool)
            .await?,
            ProjectSubscriptionKind::Metered => sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderMeteredSubscriptionStatus" = $4,
                       "updatedAt" = NOW()
                   WHERE _id = $1
                     AND "paymentProviderMeteredSubscriptionId" = $2
                     AND "paymentProviderMeteredSubscriptionStatus" IS NOT DISTINCT FROM $3
                     AND "billingMarketplace" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(sub.project_id)
            .bind(&sub.subscription_id)
            .bind(sub.stored_status.as_deref())
            .bind(new_status)
            .execute(&self.pool)
            .await?,
        };
        let written = res.rows_affected() > 0;
        if written {
            if let Some(before) = served_before.as_ref() {
                let _ = self
                    .resume_served_projects(&[sub.project_id], before, now)
                    .await;
            }
        }
        Ok(written)
    }

    async fn sync_matched_subscriptions(
        &self,
        subs: &[MatchedProjectSubscription],
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<SubscriptionSyncResult, String> {
        let mut status_cache: HashMap<String, SubscriptionStatus> = HashMap::new();
        let mut unpaid_cache: HashMap<String, bool> = HashMap::new();
        let mut written = 0u64;

        for sub in subs {
            let live_status = match status_cache.get(&sub.subscription_id) {
                Some(s) => s.clone(),
                None => {
                    let s = provider
                        .get_subscription_status(&sub.subscription_id)
                        .await
                        .map_err(billing_err_str)?;
                    status_cache.insert(sub.subscription_id.clone(), s.clone());
                    s
                }
            };
            let has_unpaid = if is_subscription_status_active(live_status.as_str()) {
                false
            } else if let Some(cid) = sub.customer_id.as_deref() {
                match unpaid_cache.get(cid) {
                    Some(&u) => u,
                    None => {
                        let invoices = provider.get_invoices(cid).await.map_err(billing_err_str)?;
                        let unpaid = invoices
                            .iter()
                            .any(|i| matches!(i.status.as_str(), "open" | "uncollectible"));
                        unpaid_cache.insert(cid.to_string(), unpaid);
                        unpaid
                    }
                }
            } else {
                false
            };
            let target = status_to_store(live_status, has_unpaid);
            if sub.stored_status.as_deref() == Some(target.as_str()) {
                continue;
            }
            if self
                .write_subscription_status_cas(sub, target.as_str(), now)
                .await
                .map_err(billing_err_str)?
            {
                written += 1;
            }
        }
        Ok(SubscriptionSyncResult {
            subscriptions_found: subs.len() as u64,
            statuses_written: written,
        })
    }

    /// Node's `SubscriptionStatusSync.syncFromWebhookEvent`: re-reads live status from Stripe,
    /// checks unpaid invoices for inactive statuses, and CAS-updates matching non-marketplace rows.
    /// Provider read errors are logged without failing the webhook; PostgreSQL errors propagate.
    pub async fn sync_from_webhook_event(
        &self,
        event: &StripeWebhookEvent,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<SubscriptionSyncResult, sqlx::Error> {
        let obj = &event.data["object"];
        let subs = match event.event_type.as_str() {
            "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted" => {
                let Some(sub_id) = obj["id"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(SubscriptionSyncResult::default());
                };
                self.find_project_subscriptions_by_sub_id(sub_id).await?
            }
            "invoice.paid" | "invoice.payment_failed" => {
                let Some(cid) = obj["customer"].as_str().filter(|s| !s.is_empty()) else {
                    return Ok(SubscriptionSyncResult::default());
                };
                let subs = self.find_project_subscriptions_by_customer_id(cid).await?;
                if event.event_type == "invoice.paid"
                    && subs.iter().all(|s| {
                        s.stored_status
                            .as_deref()
                            .is_some_and(is_subscription_status_active)
                    })
                {
                    return Ok(SubscriptionSyncResult {
                        subscriptions_found: subs.len() as u64,
                        statuses_written: 0,
                    });
                }
                subs
            }
            _ => return Ok(SubscriptionSyncResult::default()),
        };
        match self.sync_matched_subscriptions(&subs, provider, now).await {
            Ok(res) => Ok(res),
            Err(err) => {
                tracing::error!(%err, event_id = %event.id, "SubscriptionStatusSync provider error");
                Ok(SubscriptionSyncResult {
                    subscriptions_found: subs.len() as u64,
                    statuses_written: 0,
                })
            }
        }
    }

    /// Marks trials whose `"trialEndsAt" <= now` and status is still `'trialing'` as `'past_due'`.
    pub async fn check_trial_expiry(&self, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = 'past_due',
                   "paymentFailedDate" = COALESCE("paymentFailedDate", $1),
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND "billingMarketplace" IS NULL
                 AND "paymentProviderSubscriptionStatus" = 'trialing'
                 AND "trialEndsAt" IS NOT NULL
                 AND "trialEndsAt" <= $1"#,
        )
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Reconciles subscription statuses from `provider` (if provided) plus expired trials.
    pub async fn check_subscription_statuses(
        &self,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut updated = self
            .check_trial_expiry(now)
            .await
            .map_err(billing_err_str)?;
        let Some(provider) = provider else {
            return Ok(updated);
        };
        let mut starting_after: Option<String> = None;
        loop {
            let page = provider
                .list_subscription_statuses(starting_after.as_deref(), 100)
                .await
                .map_err(billing_err_str)?;
            for entry in &page.subscriptions {
                updated += self
                    .update_subscription_status_by_id(&entry.id, entry.status.as_str(), now)
                    .await
                    .map_err(billing_err_str)?;
            }
            let last_id = page.subscriptions.last().map(|s| s.id.clone());
            if !page.has_more || last_id.is_none() {
                break;
            }
            starting_after = last_id;
        }
        Ok(updated)
    }

    /// Node's `SubscriptionStatusReconciliation`: daily cursor pass backed by Valkey
    /// `billing-subscription-status-pass-v1`, skipping marketplace projects, applying
    /// `status_to_store` + CAS writes + `ProjectsServedAgain`, and resetting the cursor
    /// if Stripe returns [`BillingError::SubscriptionStatusCursorMissing`].
    pub async fn check_subscription_statuses_with_pass(
        &self,
        provider: Option<&dyn BillingProvider>,
        cache: Option<&dyn CacheBackend>,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        let Some(provider) = provider else {
            return self.check_trial_expiry(now).await.map_err(billing_err_str);
        };
        let trial_updates = 0u64;

        let existing: Option<SubscriptionStatusPassState> = match cache {
            Some(c) => c
                .get(SUBSCRIPTION_STATUS_PASS_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            None => None,
        };

        let mut state = match existing {
            Some(prev) if prev.completed_at.is_some() => {
                if !start_pass_when_done && prev.started_at.date_naive() == now.date_naive() {
                    return Ok(trial_updates);
                }
                SubscriptionStatusPassState {
                    started_at: now,
                    starting_after: None,
                    completed_at: None,
                    subscriptions_read: 0,
                    statuses_written: 0,
                }
            }
            Some(prev) => prev,
            None => SubscriptionStatusPassState {
                started_at: now,
                starting_after: None,
                completed_at: None,
                subscriptions_read: 0,
                statuses_written: 0,
            },
        };

        let mut run_written = trial_updates;
        let mut unpaid_cache: HashMap<String, bool> = HashMap::new();

        loop {
            let page = match provider
                .list_subscription_statuses(state.starting_after.as_deref(), 100)
                .await
            {
                Ok(page) => page,
                Err(BillingError::SubscriptionStatusCursorMissing { .. }) => {
                    state.starting_after = None;
                    state.started_at = now;
                    state.subscriptions_read = 0;
                    state.statuses_written = 0;
                    self.save_subscription_pass(cache, &state).await;
                    provider
                        .list_subscription_statuses(None, 100)
                        .await
                        .map_err(billing_err_str)?
                }
                Err(err) => return Err(err.to_string()),
            };

            state.subscriptions_read += page.subscriptions.len() as u64;
            for entry in &page.subscriptions {
                let subs = self
                    .find_project_subscriptions_by_sub_id(&entry.id)
                    .await
                    .map_err(billing_err_str)?;
                for sub in &subs {
                    let has_unpaid = if is_subscription_status_active(entry.status.as_str()) {
                        false
                    } else if let Some(cid) = sub.customer_id.as_deref() {
                        match unpaid_cache.get(cid) {
                            Some(&u) => u,
                            None => match provider.get_invoices(cid).await {
                                Ok(invs) => {
                                    let unpaid = invs.iter().any(|i| {
                                        matches!(i.status.as_str(), "open" | "uncollectible")
                                    });
                                    unpaid_cache.insert(cid.to_string(), unpaid);
                                    unpaid
                                }
                                Err(err) => {
                                    log_billing_error(&format!(
                                        "CheckSubscriptionStatus project={} customer={cid}: get_invoices failed ({err}); continuing",
                                        sub.project_id
                                    ));
                                    continue;
                                }
                            },
                        }
                    } else {
                        false
                    };
                    let target = status_to_store(entry.status.clone(), has_unpaid);
                    if sub.stored_status.as_deref() == Some(target.as_str()) {
                        continue;
                    }
                    // Re-read fresh status before writing so a concurrent webhook is never overwritten.
                    let fresh = match provider.get_subscription_status(&sub.subscription_id).await {
                        Ok(status) => status,
                        Err(err) => {
                            log_billing_error(&format!(
                                "CheckSubscriptionStatus project={} subscription={}: get_subscription_status failed ({err}); continuing",
                                sub.project_id, sub.subscription_id
                            ));
                            continue;
                        }
                    };
                    let fresh_target = status_to_store(fresh, has_unpaid);
                    if sub.stored_status.as_deref() == Some(fresh_target.as_str()) {
                        continue;
                    }
                    if self
                        .write_subscription_status_cas(sub, fresh_target.as_str(), now)
                        .await
                        .map_err(billing_err_str)?
                    {
                        state.statuses_written += 1;
                        run_written += 1;
                    }
                }
            }

            let last_id = page.subscriptions.last().map(|s| s.id.clone());
            state.starting_after = last_id.clone();
            if !page.has_more || last_id.is_none() {
                state.completed_at = Some(now);
                self.save_subscription_pass(cache, &state).await;
                break;
            }
            self.save_subscription_pass(cache, &state).await;
        }
        Ok(run_written)
    }

    async fn save_subscription_pass(
        &self,
        cache: Option<&dyn CacheBackend>,
        state: &SubscriptionStatusPassState,
    ) {
        if let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(state)) {
            let _ = cache
                .set(
                    SUBSCRIPTION_STATUS_PASS_KEY,
                    encoded,
                    Duration::from_secs(PASS_CURSOR_TTL_SECS),
                )
                .await;
        }
    }

    /// Fills NULL `"Project"."planName"` rows from `"paymentProviderPlanId"` (or `"Free"`).
    pub async fn populate_missing_plan_names(&self) -> Result<u64, sqlx::Error> {
        self.populate_missing_plan_names_with_plans(&SubscriptionPlans::default())
            .await
    }

    /// Fills NULL `"Project"."planName"` rows using [`SubscriptionPlans`] (mapping Stripe
    /// price IDs to plan names like `"Growth"`, `"Scale"`, `"Free"`), falling back to
    /// raw/Free only when `plans` has no configured plans.
    pub async fn populate_missing_plan_names_with_plans(
        &self,
        plans: &SubscriptionPlans,
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderPlanId"
               FROM "Project"
               WHERE "planName" IS NULL
                 AND "paymentProviderPlanId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut updated = 0u64;
        let has_configured_plans = !plans.plans().is_empty();
        for (pid, plan_id) in rows {
            let Some(id) = plan_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let resolved_name: Option<&str> = if has_configured_plans {
                plans.by_id(id).map(|p| p.name())
            } else {
                Some(id)
            };
            let Some(name) = resolved_name else {
                tracing::warn!(project_id = %pid, "Skipping unknown paymentProviderPlanId during PopulatePlanNameInProject");
                continue;
            };
            let res = sqlx::query(
                r#"UPDATE "Project"
                   SET "planName" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "planName" IS NULL AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(name)
            .execute(&self.pool)
            .await?;
            updated += res.rows_affected();
        }
        Ok(updated)
    }

    /// Fills NULL `"Project"."paymentProviderSubscriptionSeats"` from distinct `"TeamMember"` count.
    pub async fn update_team_members_if_null(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project" p
               SET "paymentProviderSubscriptionSeats" = GREATEST(
                       1,
                       COALESCE(
                           (SELECT COUNT(DISTINCT tm."userId")::int
                            FROM "TeamMember" tm
                            WHERE tm."projectId" = p._id AND tm."deletedAt" IS NULL),
                           1
                       )
                   ),
                   "updatedAt" = NOW()
               WHERE p."paymentProviderSubscriptionSeats" IS NULL
                 AND p."deletedAt" IS NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Node's `SeatReconciliation`: finds subscribed projects whose stored
    /// `paymentProviderSubscriptionSeats` `IS DISTINCT FROM` distinct `TeamMember.userId`
    /// count (paged by `_id`, filtered to known `SubscriptionPlans` when configured) and
    /// syncs each through `sync_project_seats_locked`.
    pub async fn reconcile_drifted_seats(
        &self,
        provider: Option<&dyn BillingProvider>,
        plans: &SubscriptionPlans,
        semaphore: &Semaphore,
    ) -> Result<u64, String> {
        let plan_ids: Vec<String> = plans
            .plans()
            .iter()
            .flat_map(|p| {
                [p.monthly_plan_id(), p.yearly_plan_id()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect();

        if plan_ids.is_empty() && provider.is_none() {
            return self
                .update_team_members_if_null()
                .await
                .map_err(billing_err_str);
        }

        let mut after = Uuid::nil();
        let mut synced = 0u64;
        let plan_filter: Option<&[String]> = (!plan_ids.is_empty()).then_some(plan_ids.as_slice());
        loop {
            let drifted: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT p._id
                   FROM "Project" p
                   WHERE p."deletedAt" IS NULL
                     AND p."billingMarketplace" IS NULL
                     AND p."paymentProviderSubscriptionId" IS NOT NULL
                     AND ($1::text[] IS NULL OR p."paymentProviderPlanId" = ANY($1::text[]))
                     AND p._id > $2
                     AND p."paymentProviderSubscriptionSeats" IS DISTINCT FROM GREATEST(
                         1,
                         (SELECT COUNT(DISTINCT tm."userId")::int
                          FROM "TeamMember" tm
                          WHERE tm."projectId" = p._id AND tm."deletedAt" IS NULL)
                     )
                   ORDER BY p._id ASC
                   LIMIT 500"#,
            )
            .bind(plan_filter)
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;

            if drifted.is_empty() {
                break;
            }
            for pid in &drifted {
                after = *pid;
                match self
                    .sync_project_seats_locked(*pid, provider, semaphore)
                    .await
                {
                    Ok(_) => synced += 1,
                    Err(err) => {
                        log_billing_error(&format!(
                            "UpdateTeamMembersIfNull project={pid}: seat sync failed ({err}); continuing"
                        ));
                    }
                }
            }
        }
        Ok(synced)
    }

    /// Increments `"unpaidSubscriptionNotificationCount"` on past-due projects (`#14484` #6).
    pub async fn process_overdue_subscriptions(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "unpaidSubscriptionNotificationCount" = COALESCE("unpaidSubscriptionNotificationCount", 0) + 1,
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND (
                     "paymentProviderSubscriptionStatus" = 'past_due'
                     OR "paymentProviderMeteredSubscriptionStatus" = 'past_due'
                 )"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Queries accepted project owners `(user_id, email)` via `"TeamMember"` + `"TeamPermission"`.
    pub async fn find_project_owners(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT DISTINCT u._id, u.email
               FROM "User" u
               INNER JOIN "TeamMember" tm ON tm."userId" = u._id
               INNER JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId"
               WHERE tm."projectId" = $1
                 AND tm."deletedAt" IS NULL
                 AND COALESCE(tm."hasAcceptedInvitation", false) = true
                 AND tp."projectId" = $1
                 AND tp."deletedAt" IS NULL
                 AND tp."permission" = 'ProjectOwner'
                 AND COALESCE(tp."isBlockPermission", false) = false
                 AND u."deletedAt" IS NULL
                 AND u.email IS NOT NULL
                 AND TRIM(u.email) <> ''"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Node's `PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue`:
    /// emails every project owner of overdue (plan or metered) projects using
    /// `"ProjectSubscriptionOverdue.hbs"` and increments `unpaidSubscriptionNotificationCount`.
    pub async fn send_overdue_subscription_emails(
        &self,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT _id, name
               FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND (
                     "paymentProviderSubscriptionStatus" = 'past_due'
                     OR "paymentProviderMeteredSubscriptionStatus" = 'past_due'
                 )"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let trimmed_base = dashboard_url.trim_end_matches('/');
        let mut notified_projects = 0u64;
        for (project_id, project_name) in rows {
            if let Some(mailer) = mailer {
                let owners = self.find_project_owners(project_id).await?;
                let dashboard_link = format!("{trimmed_base}/dashboard/{project_id}");
                for (_owner_id, email) in owners {
                    let mut vars = Map::new();
                    vars.insert(
                        "projectName".to_string(),
                        Value::String(project_name.clone()),
                    );
                    vars.insert(
                        "projectId".to_string(),
                        Value::String(project_id.to_string()),
                    );
                    vars.insert(
                        "dashboardLink".to_string(),
                        Value::String(dashboard_link.clone()),
                    );
                    if let Err(err) = mailer
                        .send_template(
                            &email,
                            "[Action Required] OneUptime subscription is past due.",
                            "ProjectSubscriptionOverdue.hbs",
                            vars,
                            Some(project_id),
                        )
                        .await
                    {
                        let msg = format!("Overdue email failed for {project_id} ({email}): {err}");
                        tracing::error!("{msg}");
                    }
                }
            }
            sqlx::query(
                r#"UPDATE "Project"
                   SET "unpaidSubscriptionNotificationCount" = COALESCE("unpaidSubscriptionNotificationCount", 0) + 1,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .execute(&self.pool)
            .await?;
            notified_projects += 1;
        }
        Ok(notified_projects)
    }

    /// Syncs one project's seat count from `"TeamMember"` to `"Project"` and optionally Stripe.
    pub async fn sync_project_seats(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
    ) -> Result<u64, String> {
        let seats: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(billing_err_str)?;
        let seats_u64 = u64::try_from(seats.max(1)).unwrap_or(1);

        if let (Some(prov), Some(proj)) = (
            provider,
            self.get_project_billing(project_id)
                .await
                .map_err(billing_err_str)?,
        ) {
            if let (Some(sub_id), Some(plan_id)) = (proj.subscription_id, proj.plan_id) {
                // Mark seats unknown before calling Stripe so a mid-call failure is reconciled later.
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionSeats" = NULL
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .execute(&self.pool)
                .await
                .map_err(billing_err_str)?;
                prov.change_quantity(&sub_id, seats_u64, &plan_id)
                    .await
                    .map_err(billing_err_str)?;
            }
        }

        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionSeats" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(i32::try_from(seats_u64).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await
        .map_err(billing_err_str)?;

        Ok(seats_u64)
    }

    /// Syncs one project's seat count under a per-project distributed lock, held for a minute
    /// and waited for five seconds, as Node's `updateSubscriptionSeatsByUniqueTeamMembersInProject`
    /// took it. A lock that cannot be taken (another sync holds it, or Valkey is not reached)
    /// fails the sync, so the run that asked for it is tried again rather than racing the other.
    pub async fn sync_project_seats_locked(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
        semaphore: &Semaphore,
    ) -> Result<u64, String> {
        let held = semaphore
            .lock(LockRequest {
                namespace: TEAM_MEMBER_SEAT_SYNC_LOCK_NAMESPACE.to_string(),
                key: project_id.to_string(),
                lock_timeout: Some(Duration::from_secs(60)),
                acquire_timeout: Some(Duration::from_secs(5)),
                ..LockRequest::default()
            })
            .await
            .map_err(|err| {
                format!("the seats of project {project_id} were not synced: their lock was not taken ({err})")
            })?;
        let res = self.sync_project_seats(project_id, provider).await;
        let _ = semaphore.release(&held).await;
        res
    }

    /// Counts billed active monitors for `project_id` using Node's canonical
    /// `ActiveMonitorLimit.COUNT_STATEMENT`: every non-deleted monitor except `Manual`
    /// (`#14483` #3, `#14484` #3).
    pub async fn count_active_monitors(&self, project_id: Uuid) -> Result<u64, sqlx::Error> {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Monitor"
               WHERE "projectId" = $1
                 AND "monitorType" <> 'Manual'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(count.max(0)).unwrap_or(0))
    }

    /// Updates active monitor count meters on `"Project"` for `project_id` (or all projects when `None`).
    pub async fn report_active_monitor_usage(
        &self,
        project_id: Option<Uuid>,
    ) -> Result<u64, sqlx::Error> {
        let project_ids: Vec<Uuid> = match project_id {
            Some(pid) => vec![pid],
            None => sqlx::query_scalar(
                r#"SELECT _id FROM "Project" WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
            )
            .fetch_all(&self.pool)
            .await?,
        };
        let mut updated = 0u64;
        for pid in project_ids {
            let count_u64 = self.count_active_monitors(pid).await?;
            let count_i32 = i32::try_from(count_u64).unwrap_or(i32::MAX);
            sqlx::query(
                r#"UPDATE "Project"
                   SET "currentActiveMonitorsCount" = $2,
                       "paymentProviderActiveMonitorsCount" = $2,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(count_i32)
            .execute(&self.pool)
            .await?;
            updated += 1;
        }
        Ok(updated)
    }

    /// Node's `ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider`: counts non-Manual
    /// monitors, updates `currentActiveMonitorsCount`, reports quantity (or `0` when the project
    /// may no longer be charged) to Stripe metered subscription, and records
    /// `paymentProviderActiveMonitorsCount` (`#14484` #3). Interactive requests are never paced.
    pub async fn report_active_monitor_usage_with_provider(
        &self,
        project_id: Option<Uuid>,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        self.report_active_monitor_usage_with_provider_paced(
            project_id,
            billing_service,
            payg,
            None,
            now,
        )
        .await
    }

    async fn report_active_monitor_usage_with_provider_paced(
        &self,
        project_id: Option<Uuid>,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        pacer: Option<&PaymentProviderWritePacer>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return self
                .report_active_monitor_usage(project_id)
                .await
                .map_err(billing_err_str);
        };
        let project_ids: Vec<Uuid> = match project_id {
            Some(pid) => vec![pid],
            None => sqlx::query_scalar(
                r#"SELECT _id FROM "Project" WHERE "deletedAt" IS NULL ORDER BY _id ASC"#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?,
        };
        let plan = billing_service.metered_plan(ProductType::ActiveMonitoring);
        let payment_check = PgMeteredPaymentCheck::new(payg, provider.as_ref(), now);
        let mut updated = 0u64;

        for pid in project_ids {
            let count_u64 = self
                .count_active_monitors(pid)
                .await
                .map_err(billing_err_str)?;
            let count_i32 = i32::try_from(count_u64).unwrap_or(i32::MAX);

            sqlx::query(
                r#"UPDATE "Project"
                   SET "currentActiveMonitorsCount" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(count_i32)
            .execute(&self.pool)
            .await
            .map_err(billing_err_str)?;

            let metered_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT "paymentProviderMeteredSubscriptionId", "billingMarketplace"
                   FROM "Project"
                   WHERE _id = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
            .map_err(billing_err_str)?;

            let metered_sub = metered_row
                .and_then(|(sub_id, marketplace)| marketplace.is_none().then_some(sub_id).flatten())
                .filter(|s| !s.is_empty());
            if let Some(metered_sub_id) = metered_sub {
                let auth = payg
                    .authorize_usage_now(pid, true, Some(provider.as_ref()), now)
                    .await?;
                let (reported_qty, live_auth) = match auth {
                    Some(a) => (count_u64, Some(a)),
                    None => (0, None),
                };
                let mut opts = MeteredUsageWriteOptions::new(&payment_check);
                opts.live_authorization = live_auth.as_ref();
                if let Some(write_pacer) = pacer {
                    write_pacer.before_write().await;
                }
                let report_result = provider
                    .add_or_update_metered_pricing(&metered_sub_id, &plan, reported_qty, opts)
                    .await;
                count_billing_metered_report(
                    ProductType::ActiveMonitoring.as_str(),
                    report_result.is_ok(),
                );
                report_result.map_err(billing_err_str)?;
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderActiveMonitorsCount" = $2, "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(i32::try_from(reported_qty).unwrap_or(i32::MAX))
                .execute(&self.pool)
                .await
                .map_err(billing_err_str)?;
            }
            updated += 1;
        }
        Ok(updated)
    }

    /// Marks unreported `"TelemetryUsageBilling"` rows as reported and returns count processed
    /// (used when no Stripe provider is configured).
    /// Never marks `"TelemetryUsageBilling"` rows reported without a configured billing provider
    /// (`#14484` Finding 1); use [`Self::report_telemetry_metered_plan_with_alerts`] with a live
    /// provider so usage is reported to Stripe before being marked reported.
    pub async fn report_telemetry_metered_plan(
        &self,
        _now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        Ok(0)
    }

    /// Node's `MeteredPlan:ReportTelemetryMeteredPlan`: Valkey pass cursor
    /// (`billing-metered-report-pass-v1`), distributed lock, claim -> Stripe
    /// `add_or_update_metered_pricing` (idempotency key = `billingReportId`) -> release on
    /// non-unknown failure (keep claim on `UsageWriteOutcomeUnknown`), waives unauthorized/
    /// pre-cutoff usage, reports active monitors, and fires telemetry spend alerts.
    pub async fn report_telemetry_metered_plan_with_provider(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_alerts(
            billing_service,
            payg,
            cache,
            semaphore,
            None,
            "",
            now,
            start_pass_when_done,
        )
        .await
    }

    /// Full daily metered report pass with optional [`BillingMailer`] for spend alerts
    /// (`#14484` Findings 1, 3, 4), using [`MeteredReportTuning::default`].
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_alerts(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_tuning(
            billing_service,
            payg,
            cache,
            semaphore,
            mailer,
            dashboard_url,
            now,
            start_pass_when_done,
            MeteredReportTuning::default(),
        )
        .await
    }

    /// Full daily metered report pass honoring operator concurrency and Stripe write-pacing
    /// settings (`BILLING_METERED_REPORT_CONCURRENCY`, `BILLING_STRIPE_MIN_INTERVAL_MS`, `#14693`).
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_tuning(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
        tuning: MeteredReportTuning,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            // Never mark usage rows reported when no payment provider is configured (#14484 #1).
            return Ok(0);
        };
        let held = semaphore
            .lock(LockRequest {
                namespace: METERED_REPORT_LOCK_NAMESPACE.to_string(),
                key: METERED_REPORT_LOCK_KEY.to_string(),
                lock_timeout: Some(Duration::from_secs(300)),
                acquire_timeout: Some(Duration::from_secs(5)),
                ..LockRequest::default()
            })
            .await
            .ok();

        let res = self
            .run_metered_report_pass(
                billing_service,
                provider.as_ref(),
                payg,
                cache,
                mailer,
                dashboard_url,
                now,
                start_pass_when_done,
                tuning,
            )
            .await;

        release_optional_lock(semaphore, held).await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_metered_report_pass(
        &self,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
        tuning: MeteredReportTuning,
    ) -> Result<u64, String> {
        let existing: Option<MeteredReportPassState> = match cache {
            Some(c) => c
                .get(METERED_REPORT_PASS_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            None => None,
        };
        let (mut state, started_new_pass) = match existing {
            Some(prev) if prev.completed_at.is_some() => {
                if !start_pass_when_done && prev.started_at.date_naive() == now.date_naive() {
                    set_billing_metered_report_pass_projects_left(0);
                    return Ok(0);
                }
                (
                    MeteredReportPassState {
                        started_at: now,
                        after_project_id: None,
                        completed_at: None,
                        projects_reported: 0,
                    },
                    true,
                )
            }
            Some(prev) => (prev, false),
            None => (
                MeteredReportPassState {
                    started_at: now,
                    after_project_id: None,
                    completed_at: None,
                    projects_reported: 0,
                },
                true,
            ),
        };
        if started_new_pass {
            count_billing_metered_report_pass_started();
        }

        let mut rows_reported = 0u64;
        let payment_check = PgMeteredPaymentCheck::new(payg, provider, now);
        let concurrency = tuning.concurrency.max(1);
        let pacer = PaymentProviderWritePacer::new(tuning.stripe_min_interval);

        loop {
            let after = state.after_project_id.unwrap_or_else(Uuid::nil);
            let page: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT _id, "paymentProviderMeteredSubscriptionId", "billingMarketplace"
                   FROM "Project"
                   WHERE "deletedAt" IS NULL AND _id > $1
                   ORDER BY _id ASC
                   LIMIT 500"#,
            )
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;

            if page.is_empty() {
                state.completed_at = Some(now);
                self.save_metered_pass(cache, &state).await;
                let duration_secs =
                    (now - state.started_at).num_milliseconds().max(0) as f64 / 1000.0;
                record_billing_metered_report_pass_finished(duration_secs);
                set_billing_metered_report_pass_projects_left(0);
                break;
            }

            for chunk in page.chunks(concurrency) {
                let results = join_all(chunk.iter().map(|(pid, metered_sub_id, marketplace)| {
                    let payment_check = &payment_check;
                    let pacer = &pacer;
                    async move {
                        let mut project_rows = 0u64;
                        if marketplace.is_none() {
                            if let Some(sub_id) =
                                metered_sub_id.as_deref().filter(|s| !s.is_empty())
                            {
                                match self
                                    .report_project_telemetry_usage(
                                        *pid,
                                        sub_id,
                                        billing_service,
                                        provider,
                                        payg,
                                        payment_check,
                                        pacer,
                                        now,
                                    )
                                    .await
                                {
                                    Ok(count) => project_rows += count,
                                    Err(err) => {
                                        log_billing_error(&format!(
                                            "ReportTelemetryMeteredPlan project={pid}: project telemetry report failed ({err}); continuing"
                                        ));
                                    }
                                }
                                if let Err(err) = self
                                    .report_active_monitor_usage_with_provider_paced(
                                        Some(*pid),
                                        billing_service,
                                        payg,
                                        Some(pacer),
                                        now,
                                    )
                                    .await
                                {
                                    log_billing_error(&format!(
                                        "ReportTelemetryMeteredPlan project={pid}: active monitor report failed ({err}); continuing"
                                    ));
                                }
                                if let Some(m) = mailer {
                                    let _ = self
                                        .send_telemetry_spend_alerts_for_project(
                                            *pid,
                                            m,
                                            cache,
                                            dashboard_url,
                                            now,
                                        )
                                        .await;
                                }
                            }
                        }
                        (*pid, project_rows)
                    }
                }))
                .await;

                for (pid, project_rows) in results {
                    rows_reported += project_rows;
                    state.after_project_id = Some(pid);
                    state.projects_reported += 1;
                }
            }
            self.save_metered_pass(cache, &state).await;
            let remaining: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "Project" WHERE "deletedAt" IS NULL AND _id > $1"#,
            )
            .bind(state.after_project_id.unwrap_or_else(Uuid::nil))
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);
            set_billing_metered_report_pass_projects_left(u64::try_from(remaining).unwrap_or(0));
        }
        Ok(rows_reported)
    }

    /// Waives unreported `"TelemetryUsageBilling"` rows by setting `totalCostInUSD = 0`
    /// (`TelemetryUsageBillingService.waiveUnreportedUsageBilling`, `#14484` #1).
    pub async fn waive_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        product_type: Option<ProductType>,
        before: Option<DateTime<Utc>>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "totalCostInUSD" = 0, "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR "productType" = $2)
                 AND ($3::timestamptz IS NULL OR "createdAt" < $3)"#,
        )
        .bind(project_id)
        .bind(product_type.map(ProductType::as_str))
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Stages one daily `"TelemetryUsageBilling"` row with NOT NULL `primaryEntityId` and
    /// Node's canonical retention-prorated cost formula (`$0.10/GB * max(retention_days, 7) / 15.0`,
    /// `0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_telemetry_usage_row(
        &self,
        project_id: Uuid,
        primary_entity_id: Uuid,
        primary_entity_type: Option<&str>,
        day_utc: &str,
        product_type: ProductType,
        retention_days: i32,
        data_ingested_in_gb: f64,
        is_billable: bool,
    ) -> Result<Uuid, sqlx::Error> {
        let effective_retention = retention_days.max(7);
        let cost_usd = calculate_telemetry_usage_cost_usd(
            data_ingested_in_gb,
            effective_retention,
            is_billable,
        );
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" (
                   _id, version, "projectId", "primaryEntityId", "primaryEntityType",
                   day, "productType", "retainTelemetryDataForDays",
                   "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(day_utc)
        .bind(product_type.as_str())
        .bind(effective_retention)
        .bind(data_ingested_in_gb)
        .bind(cost_usd)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn report_project_telemetry_usage(
        &self,
        project_id: Uuid,
        metered_sub_id: &str,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payg: &PgPayAsYouGoService,
        payment_check: &PgMeteredPaymentCheck<'_>,
        pacer: &PaymentProviderWritePacer,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let Some(auth) = payg
            .authorize_usage_now(project_id, true, Some(provider), now)
            .await?
        else {
            self.waive_unreported_telemetry_usage(project_id, None, None)
                .await
                .map_err(billing_err_str)?;
            return Ok(0);
        };

        // Old usage is no debt of a customer who adds their first card: what was counted
        // before the project's telemetry starts to be billed is waived, and never staged.
        // Nothing is charged while it could not be waived.
        let billing_start = payg
            .telemetry_billing_start(project_id, provider, now)
            .await;
        let starts_at = billing_start.as_ref().ok().copied().flatten();
        if let Some(starts_at) = starts_at {
            self.waive_unreported_telemetry_usage(project_id, None, Some(starts_at))
                .await
                .map_err(billing_err_str)?;
        }
        let staged = self.stage_telemetry_usage(project_id, starts_at, now).await;
        // The start could not be read: the days are staged, so the usage pages show them,
        // and nothing is charged until a later report reads it and waives what is before it.
        billing_start?;

        let reported = self
            .report_unreported_telemetry_usage(
                project_id,
                metered_sub_id,
                billing_service,
                provider,
                payment_check,
                pacer,
                &auth,
                now,
            )
            .await;
        // A day that failed to stage kept none of the others from being billed.
        match staged {
            Ok(()) => reported,
            Err(err) => reported.and(Err(err)),
        }
    }

    /// Stages the usage of every day of the past week `project_id` sent telemetry on and has
    /// no usage row of yet, from `starts_at` on, each product at its price
    /// (`stageUnstagedTelemetryUsageForProject`). A day that fails is staged by the next
    /// report; the first failure is answered once every product was tried.
    async fn stage_telemetry_usage(
        &self,
        project_id: Uuid,
        starts_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Ok(());
        };
        let staging = UsageStaging {
            pool: &self.pool,
            clickhouse,
        };
        let mut first_failure = None;
        for product in UsageProduct::ALL {
            let staged = staging
                .stage_unstaged_days(project_id, product, starts_at, UsageCost::Billed, now)
                .await;
            if let Err(err) = staged {
                first_failure.get_or_insert_with(|| err.to_string());
            }
        }
        first_failure.map_or(Ok(()), Err)
    }

    /// Charges a project's unreported usage, a product at a time, once it comes to a dollar.
    #[allow(clippy::too_many_arguments)]
    async fn report_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        metered_sub_id: &str,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payment_check: &PgMeteredPaymentCheck<'_>,
        pacer: &PaymentProviderWritePacer,
        auth: &LiveUsageAuthorization,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let rows: Vec<(Uuid, String, f64)> = sqlx::query_as(
            r#"SELECT _id, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;

        if rows.is_empty() {
            return Ok(0);
        }

        let mut by_product: HashMap<ProductType, (Vec<Uuid>, f64)> = HashMap::new();
        for (id, raw_product, cost) in rows {
            if let Some(product) = ProductType::parse(&raw_product) {
                let entry = by_product
                    .entry(product)
                    .or_insert_with(|| (Vec::new(), 0.0));
                entry.0.push(id);
                entry.1 += cost;
            }
        }

        let mut total_rows_reported = 0u64;
        for (product, (ids, total_usd)) in by_product {
            if total_usd < 1.0 || !billing_service.has_metered_plan_price_id(product) {
                continue;
            }
            let total_cents = (total_usd * 100.0).round() as u64;
            let report_id = Uuid::new_v4();
            let claimed: Vec<Uuid> = sqlx::query_scalar(
                r#"UPDATE "TelemetryUsageBilling"
                   SET "isReportedToBillingProvider" = true,
                       "reportedToBillingProviderAt" = $2,
                       "billingReportId" = $3,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND _id = ANY($4::uuid[])
                     AND "isReportedToBillingProvider" = false
                     AND "deletedAt" IS NULL
                   RETURNING _id"#,
            )
            .bind(project_id)
            .bind(now)
            .bind(report_id)
            .bind(&ids)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;
            if claimed.is_empty() {
                continue;
            }

            let report_id_str = report_id.to_string();
            let mut opts = MeteredUsageWriteOptions::new(payment_check);
            opts.live_authorization = Some(auth);
            opts.idempotency_key = Some(&report_id_str);
            let plan = billing_service.metered_plan(product);
            pacer.before_write().await;
            let write_result = provider
                .add_or_update_metered_pricing(metered_sub_id, &plan, total_cents, opts)
                .await;
            count_billing_metered_report(product.as_str(), write_result.is_ok());
            match write_result {
                Ok(()) => {
                    total_rows_reported += claimed.len() as u64;
                }
                Err(BillingError::UsageWriteOutcomeUnknown(msg)) => {
                    tracing::error!("Telemetry usage outcome unknown for {project_id}/{report_id}; keeping claimed: {msg}");
                    return Err(msg);
                }
                Err(err) => {
                    let release_res = sqlx::query(
                        r#"UPDATE "TelemetryUsageBilling"
                           SET "isReportedToBillingProvider" = false,
                               "reportedToBillingProviderAt" = NULL,
                               "billingReportId" = NULL,
                               "updatedAt" = NOW()
                           WHERE "projectId" = $1
                             AND _id = ANY($2::uuid[])
                             AND "billingReportId" = $3"#,
                    )
                    .bind(project_id)
                    .bind(&claimed)
                    .bind(report_id)
                    .execute(&self.pool)
                    .await;
                    return Err(format_claim_release_outcome(
                        &err.to_string(),
                        release_res.err(),
                        project_id,
                        report_id,
                    ));
                }
            }
        }
        Ok(total_rows_reported)
    }

    async fn save_metered_pass(
        &self,
        cache: Option<&dyn CacheBackend>,
        state: &MeteredReportPassState,
    ) {
        if let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(state)) {
            let _ = cache
                .set(
                    METERED_REPORT_PASS_KEY,
                    encoded,
                    Duration::from_secs(PASS_CURSOR_TTL_SECS),
                )
                .await;
        }
    }

    /// Dispatches a verified Stripe webhook event to PostgreSQL billing tables (legacy direct path).
    pub async fn apply_webhook_event(
        &self,
        event: &StripeWebhookEvent,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let obj = &event.data["object"];
        match event.event_type.as_str() {
            "payment_method.attached" => {
                if let (Some(cid), Some(pm_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let method_type = obj["type"].as_str().unwrap_or("card");
                        let last4 = obj["card"]["last4"].as_str().unwrap_or("0000");
                        self.upsert_payment_method(pid, cid, pm_id, method_type, last4, true, now)
                            .await?;
                    }
                }
            }
            "payment_method.detached" => {
                if let Some(pm_id) = obj["id"].as_str() {
                    self.detach_payment_method(pm_id, now).await?;
                }
            }
            "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted" => {
                if let Some(sub_id) = obj["id"].as_str() {
                    let status = obj["status"].as_str().unwrap_or("canceled");
                    self.update_subscription_status_by_id(sub_id, status, now)
                        .await?;
                }
            }
            "invoice.payment_succeeded" | "invoice.paid" | "invoice.payment_failed" => {
                if let (Some(cid), Some(inv_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let amount_cents = obj["amount_paid"]
                            .as_i64()
                            .or_else(|| obj["amount_due"].as_i64())
                            .unwrap_or(0);
                        let currency = obj["currency"].as_str().unwrap_or("usd");
                        let link = obj["invoice_pdf"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| obj["hosted_invoice_url"].as_str())
                            .unwrap_or("https://billing.stripe.com");
                        let status = if event.event_type == "invoice.payment_failed" {
                            "open"
                        } else {
                            "paid"
                        };
                        self.upsert_invoice(
                            pid,
                            cid,
                            obj["subscription"].as_str(),
                            inv_id,
                            amount_cents as f64,
                            currency,
                            link,
                            status,
                            Some(now),
                            obj["number"].as_str(),
                        )
                        .await?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn row_to_project_billing(row: ProjectBillingRow) -> ProjectBillingRecord {
    ProjectBillingRecord {
        project_id: row.0,
        customer_id: row.1,
        plan_id: row.2,
        plan_name: row.3,
        subscription_id: row.4,
        subscription_status: row.5,
        subscription_seats: row.6,
        has_payment_method: row.7,
        billing_marketplace: row.8,
        trial_ends_at: row.9,
    }
}

// ============================================================================
// SMS / Call Notification Balance Recharge Service (#13892)
// ============================================================================

/// Parameters for [`PgNotificationRechargeService::recharge_balance`].
#[derive(Debug, Clone, Copy)]
pub struct NotificationRechargeRequest {
    /// Project being recharged.
    pub project_id: Uuid,
    /// Amount in USD (`20.0..=1000.0`).
    pub amount_in_usd: f64,
    /// `true` for Auto Recharge, `false` for manual recharge.
    pub is_automatic: bool,
    /// Whether to email project owners confirming the recharge.
    pub send_owner_confirmation_email: bool,
}

/// PostgreSQL + Semaphore + BillingProvider SMS/Call balance recharge service
/// (`NotificationService.rechargeBalance` / `chargeAndCredit`).
#[derive(Clone)]
pub struct PgNotificationRechargeService {
    store: Arc<PgBillingStore>,
    semaphore: Arc<Semaphore>,
    mailer: Option<Arc<dyn BillingMailer>>,
    dashboard_url: String,
    lock_acquire_timeout: Duration,
}

impl fmt::Debug for PgNotificationRechargeService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgNotificationRechargeService")
            .field("has_mailer", &self.mailer.is_some())
            .finish_non_exhaustive()
    }
}

impl PgNotificationRechargeService {
    /// Creates a new [`PgNotificationRechargeService`].
    pub fn new(
        store: Arc<PgBillingStore>,
        semaphore: Arc<Semaphore>,
        mailer: Option<Arc<dyn BillingMailer>>,
        dashboard_url: impl Into<String>,
    ) -> Self {
        Self {
            store,
            semaphore,
            mailer,
            dashboard_url: dashboard_url.into(),
            lock_acquire_timeout: Duration::from_secs(15),
        }
    }

    /// Overrides how long recharge waits for the per-project distributed lock.
    pub fn with_lock_acquire_timeout(mut self, timeout: Duration) -> Self {
        self.lock_acquire_timeout = timeout;
        self
    }

    /// Charges the project's cloud marketplace or Stripe card under a distributed lock,
    /// atomically increments `"Project"."smsOrCallCurrentBalanceInUSDCents"`, optionally
    /// sends owner confirmation emails, and returns the updated balance in USD cents.
    pub async fn recharge_balance(
        &self,
        req: NotificationRechargeRequest,
        is_billing_enabled: bool,
        provider: Option<&dyn BillingProvider>,
    ) -> Result<i64, BillingError> {
        if !is_billing_enabled {
            return Err(BillingError::BadData("Billing is not enabled".to_string()));
        }
        if !req.amount_in_usd.is_finite()
            || !(MIN_NOTIFICATION_RECHARGE_USD..=MAX_NOTIFICATION_RECHARGE_USD)
                .contains(&req.amount_in_usd)
        {
            return Err(BillingError::BadData(
                "Amount should be between $20 and $1000.".to_string(),
            ));
        }
        let Some(provider) = provider else {
            return Err(BillingError::NotEnabled);
        };

        let held = self
            .semaphore
            .lock(LockRequest {
                namespace: NOTIFICATION_RECHARGE_LOCK_NAMESPACE.to_string(),
                key: req.project_id.to_string(),
                lock_timeout: Some(Duration::from_secs(30)),
                acquire_timeout: Some(self.lock_acquire_timeout),
                ..LockRequest::default()
            })
            .await
            .map_err(|e| BillingError::ServiceUnavailable(e.to_string()))?;

        let result = self.charge_and_credit(req, provider).await;
        let _ = self.semaphore.release(&held).await;
        result
    }

    async fn charge_and_credit(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        type RechargeProjectRow = (
            String,
            Option<String>,
            Option<String>,
            Option<bool>,
            Option<String>,
        );
        let row: Option<RechargeProjectRow> = sqlx::query_as(
            r#"SELECT name, "paymentProviderCustomerId", "billingMarketplace",
                      "sendInvoicesByEmail", "financeAccountingEmail"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(req.project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;

        let Some((project_name, customer_id, billing_marketplace, send_invoices, finance_email)) =
            row
        else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };

        if billing_marketplace.is_some() {
            let pid_str = req.project_id.to_string();
            provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: &pid_str,
                    balance_type: MarketplaceBalanceType::SmsOrCall,
                    amount_in_usd: req.amount_in_usd,
                    is_automatic: req.is_automatic,
                })
                .await?;
        } else {
            let Some(cid) = customer_id.filter(|s| !s.is_empty()) else {
                return Err(BillingError::BadData(
                    "Payment Provider customer not found".to_string(),
                ));
            };
            if !provider.has_payment_methods(&cid).await? {
                return Err(BillingError::BadData(
                    NO_PAYMENT_METHODS_MESSAGE.to_string(),
                ));
            }
            let finance_emails = finance_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default();
            let finance_email_refs: Vec<&str> = finance_emails.iter().map(String::as_str).collect();
            let pid_str = req.project_id.to_string();
            provider
                .generate_invoice_and_charge_customer_with_email(
                    InvoiceCharge {
                        customer_id: &cid,
                        item_text: "SMS and Call Balance Recharge",
                        amount_in_usd: req.amount_in_usd,
                    },
                    Some(InvoiceEmailOptions {
                        send_invoice_by_email: send_invoices.unwrap_or(false),
                        recipient_emails: &finance_email_refs,
                        project_id: Some(&pid_str),
                    }),
                )
                .await
                .map_err(|err| match err {
                    BillingError::StripeApi { message, .. } => {
                        BillingError::BadData(format_payment_not_completed_message(&message))
                    }
                    other => other,
                })?;
        }

        let added_cents = (req.amount_in_usd * 100.0).round() as i64;
        let new_balance_row = sqlx::query(
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = COALESCE("smsOrCallCurrentBalanceInUSDCents", 0) + $2,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL
               RETURNING "smsOrCallCurrentBalanceInUSDCents"::bigint AS balance"#,
        )
        .bind(req.project_id)
        .bind(added_cents)
        .fetch_one(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;
        let new_balance_cents: i64 = new_balance_row.get("balance");

        if req.send_owner_confirmation_email {
            if let Some(mailer) = self.mailer.as_deref() {
                let owners = self
                    .store
                    .find_project_owners(req.project_id)
                    .await
                    .unwrap_or_default();
                let trimmed_base = self.dashboard_url.trim_end_matches('/');
                let subject =
                    format!("SMS and Call balance recharged for project - {project_name}");
                for (_owner_id, email) in owners {
                    let mut vars = Map::new();
                    vars.insert("title".to_string(), Value::String(subject.clone()));
                    vars.insert(
                        "message".to_string(),
                        Value::String(format!(
                            "Your SMS and Call balance for project {project_name} was recharged by ${:.2}. Current balance: ${:.2}.",
                            req.amount_in_usd,
                            new_balance_cents as f64 / 100.0
                        )),
                    );
                    vars.insert(
                        "dashboardLink".to_string(),
                        Value::String(format!(
                            "{trimmed_base}/dashboard/{}/settings/notification-settings",
                            req.project_id
                        )),
                    );
                    let _ = mailer
                        .send_template(
                            &email,
                            &subject,
                            "SimpleMessage.hbs",
                            vars,
                            Some(req.project_id),
                        )
                        .await;
                }
            }
        }

        Ok(new_balance_cents)
    }
}

// ============================================================================
// PostgreSQL-backed `/api/billing/*` and Custom Billing POST Router (#14239)
// ============================================================================

/// Shared PostgreSQL-backed state for the billing routes mounted under `/api`.
pub struct PgBillingApiState {
    /// Whether SaaS billing is enabled (`BILLING_ENABLED=true`).
    pub is_billing_enabled: bool,
    /// Stripe webhook signing secret (`BILLING_WEBHOOK_SECRET`).
    pub webhook_secret: String,
    /// Stripe / Enterprise billing provider (optional when client initialization failed).
    pub provider: Option<Arc<dyn BillingProvider>>,
    /// PostgreSQL billing store.
    pub store: Arc<PgBillingStore>,
    /// Shared Valkey/local cache backend for `billing-admission` and `billing-invoice-list-read`.
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Distributed mutex backend matching Node's `Semaphore`.
    pub semaphore: Arc<Semaphore>,
    /// Configured subscription plans from `SUBSCRIPTION_PLAN_*`.
    pub plans: SubscriptionPlans,
    /// Transactional billing mailer (`Invoice.hbs`).
    pub mailer: Option<Arc<dyn BillingMailer>>,
    /// Background marketing event sink (`BillingMarketingEvents`).
    pub marketing_events: Arc<dyn MarketingEventSink>,
    /// Base dashboard URL for invoice/billing links.
    pub dashboard_url: String,
}

impl PgBillingApiState {
    /// Constructs a [`PgBillingApiState`] with default local semaphore, empty plans,
    /// no cache/mailer, and [`LoggingMarketingEventSink`].
    pub fn new(
        is_billing_enabled: bool,
        webhook_secret: impl Into<String>,
        provider: Option<Arc<dyn BillingProvider>>,
        store: Arc<PgBillingStore>,
    ) -> Self {
        Self {
            is_billing_enabled,
            webhook_secret: webhook_secret.into(),
            provider,
            store,
            cache: None,
            semaphore: Arc::new(Semaphore::in_process()),
            plans: SubscriptionPlans::default(),
            mailer: None,
            marketing_events: Arc::new(LoggingMarketingEventSink),
            dashboard_url: String::new(),
        }
    }

    /// Attaches a shared cache backend (`ValkeyCacheBackend` or `LocalCacheBackend`).
    pub fn with_cache(mut self, cache: Option<Arc<dyn CacheBackend>>) -> Self {
        self.cache = cache;
        self
    }

    /// Attaches a [`Semaphore`] mutex backend.
    pub fn with_semaphore(mut self, semaphore: Arc<Semaphore>) -> Self {
        self.semaphore = semaphore;
        self
    }

    /// Attaches configured [`SubscriptionPlans`].
    pub fn with_plans(mut self, plans: SubscriptionPlans) -> Self {
        self.plans = plans;
        self
    }

    /// Attaches a [`BillingMailer`] for `invoice.finalized` email delivery.
    pub fn with_mailer(mut self, mailer: Option<Arc<dyn BillingMailer>>) -> Self {
        self.mailer = mailer;
        self
    }

    /// Attaches a custom [`MarketingEventSink`].
    pub fn with_marketing_events(mut self, sink: Arc<dyn MarketingEventSink>) -> Self {
        self.marketing_events = sink;
        self
    }

    /// Sets the base dashboard URL used in invoice emails.
    pub fn with_dashboard_url(mut self, url: impl Into<String>) -> Self {
        self.dashboard_url = url.into();
        self
    }

    fn payg(&self) -> PgPayAsYouGoService {
        PgPayAsYouGoService::new(
            Arc::clone(&self.store),
            self.cache.clone(),
            self.plans.clone(),
        )
    }
}

impl fmt::Debug for PgBillingApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgBillingApiState")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .finish_non_exhaustive()
    }
}

/// Builds the PostgreSQL-backed Billing router mounted under `/api`:
/// - `POST /billing-payment-methods/setup`
/// - `POST /billing-payment-methods/set-default`
/// - `POST /billing-invoices/pay`
/// - `GET /billing/pay-as-you-go-status`
/// - `GET /billing/customer-balance`
/// - `POST /billing/webhook`
pub fn build_pg_billing_router(state: Arc<PgBillingApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/billing/webhook", post(pg_billing_webhook))
        .route(
            "/billing/pay-as-you-go-status",
            get(pg_pay_as_you_go_status),
        )
        .route("/billing/customer-balance", get(pg_customer_balance))
        .route(
            "/billing-payment-methods/setup",
            post(pg_payment_method_setup),
        )
        .route(
            "/billing-payment-methods/set-default",
            post(pg_payment_method_set_default),
        )
        .route("/billing-invoices/pay", post(pg_invoice_pay))
        .route(
            "/reseller-plan/action/{reseller_id}",
            post(pg_reseller_plan_action),
        )
        .with_state(state);
    with_callers(router, auth)
}

fn parse_optional_json_object(body: &Bytes) -> Map<String, Value> {
    if body.is_empty() {
        return Map::new();
    }
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default()
}

fn body_contains_project_id(body: &Map<String, Value>) -> bool {
    body.get("projectId").is_some_and(|v| !v.is_null())
}

fn billing_error_response(err: BillingError, headers: &HeaderMap) -> Response {
    let (status, message) = err.node_answer();
    match message {
        Some(text) => thrown(
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_REQUEST),
            text,
        ),
        None => unexplained(headers),
    }
}

async fn load_project_customer_id(
    state: &PgBillingApiState,
    pid_raw: Option<&str>,
    headers: &HeaderMap,
) -> Result<(Uuid, String), Response> {
    let Some(project_id) = pid_raw.and_then(|s| Uuid::parse_str(s).ok()) else {
        return Err(thrown(StatusCode::BAD_REQUEST, "Project not found"));
    };
    let project = match state.store.get_project_billing(project_id).await {
        Ok(Some(rec)) => rec,
        Ok(None) => return Err(thrown(StatusCode::BAD_REQUEST, "Project not found")),
        Err(err) => {
            tracing::error!(%err, "Reading project billing row failed");
            return Err(unexplained(headers));
        }
    };
    let Some(cid) = project.customer_id.filter(|s| !s.is_empty()) else {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "Payment Provider customer not found",
        ));
    };
    Ok((project_id, cid))
}

async fn prepare_billing_post_request(
    state: &PgBillingApiState,
    caller: Caller,
    headers: &HeaderMap,
    raw_body: &Bytes,
    permissions: &[&str],
    perm_refusal: &str,
) -> Result<(Uuid, String, Map<String, Value>, Arc<dyn BillingProvider>), Response> {
    let session = caller.signed_in().await?;
    if !state.is_billing_enabled {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "Billing is not enabled for this server",
        ));
    }
    let body = parse_optional_json_object(raw_body);
    if body_contains_project_id(&body) {
        return Err(thrown(
            StatusCode::BAD_REQUEST,
            "projectId should not be passed in the request body. The project is resolved from the tenantid header.",
        ));
    }
    if !session.holds_any_of(permissions) && !session.is_master_admin() {
        return Err(thrown(StatusCode::BAD_REQUEST, perm_refusal));
    }
    let (project_id, cid) = load_project_customer_id(state, session.project_id(), headers).await?;
    let Some(provider) = state.provider.clone() else {
        return Err(unexplained(headers));
    };
    Ok((project_id, cid, body, provider))
}

async fn pg_payment_method_setup(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let (_project_id, cid, _body, provider) = match prepare_billing_post_request(
        &state,
        caller,
        &headers,
        &raw_body,
        PAYMENT_METHOD_ADD_PERMISSIONS,
        "Only Project Owners or members with Manage Billing access can add payment methods.",
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    match provider.get_setup_intent_secret(&cid).await {
        Ok(secret) => (StatusCode::OK, Json(json!({ "setupIntent": secret }))).into_response(),
        Err(err) => billing_error_response(err, &headers),
    }
}

async fn pg_payment_method_set_default(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let (project_id, cid, body, provider) = match prepare_billing_post_request(
        &state,
        caller,
        &headers,
        &raw_body,
        PAYMENT_METHOD_SET_DEFAULT_PERMISSIONS,
        "Only Project Owners or members with Manage Billing access can change the default payment method.",
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    let pm_id = body
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("paymentProviderPaymentMethodId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(pm_id) = pm_id else {
        return thrown(StatusCode::BAD_REQUEST, "Payment method ID not found");
    };
    if let Err(err) = provider.make_payment_method_default(&cid, pm_id).await {
        return billing_error_response(err, &headers);
    }
    state.payg().invalidate(project_id).await;
    (StatusCode::OK, Json(json!({}))).into_response()
}

fn is_pending_payment_refusal(err: &BillingError) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("payment is already")
        || msg.contains("pending payment")
        || msg.contains("already being processed")
}

async fn finish_settled_invoice_payment(
    state: &PgBillingApiState,
    provider: &dyn BillingProvider,
    project_id: Uuid,
    customer_id: &str,
    invoice_id: &str,
    status: &str,
    now: DateTime<Utc>,
) {
    PgBillingStore::forget_invoice_list_read(state.cache.as_deref(), project_id).await;
    let _ = sqlx::query(
        r#"UPDATE "BillingInvoice"
           SET status = $2, "updatedAt" = NOW()
           WHERE "projectId" = $1 AND "paymentProviderInvoiceId" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(status)
    .bind(invoice_id)
    .execute(&state.store.pool)
    .await;
    if let Err(err) = provider
        .sync_subscription_payment_methods_with_customer_default(customer_id)
        .await
    {
        tracing::error!("Best-effort subscription pin sync failed for {project_id}: {err}");
    }
    let _ = state
        .store
        .refresh_subscription_status_with_plans(
            project_id,
            provider,
            &state.plans,
            &BillingSettings::default(),
            &state.semaphore,
            now,
        )
        .await;
}

#[allow(clippy::too_many_arguments)]
async fn resolve_open_invoice_payment_intent(
    state: &PgBillingApiState,
    provider: &dyn BillingProvider,
    project_id: Uuid,
    customer_id: &str,
    invoice_id: &str,
    pi_id: &str,
    now: DateTime<Utc>,
    require_client_secret_error: bool,
) -> Option<Response> {
    let pi = provider.get_payment_intent(pi_id).await.ok()?;
    if pi.status == "processing" {
        finish_settled_invoice_payment(
            state,
            provider,
            project_id,
            customer_id,
            invoice_id,
            "open",
            now,
        )
        .await;
        return Some((StatusCode::OK, Json(json!({ "paymentProcessing": true }))).into_response());
    }
    if matches!(
        pi.status.as_str(),
        "requires_action" | "requires_confirmation"
    ) {
        if let Some(secret) = pi.client_secret {
            return Some((StatusCode::OK, Json(json!({ "clientSecret": secret }))).into_response());
        }
        if require_client_secret_error {
            return Some(thrown(
                StatusCode::BAD_REQUEST,
                "This payment needs to be confirmed with your bank, but the payment provider did not return the details needed to do that. Please try again later.",
            ));
        }
    }
    if pi.status == "succeeded" {
        finish_settled_invoice_payment(
            state,
            provider,
            project_id,
            customer_id,
            invoice_id,
            "paid",
            now,
        )
        .await;
        return Some((StatusCode::OK, Json(json!({ "status": "paid" }))).into_response());
    }
    None
}

async fn pg_invoice_pay(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let (project_id, cid, body, provider) = match prepare_billing_post_request(
        &state,
        caller,
        &headers,
        &raw_body,
        PROJECT_INVOICE_PAY_PERMISSIONS,
        "Only Project Owners or members with Manage Billing or Edit Invoices access can pay invoices.",
    )
    .await
    {
        Ok(parts) => parts,
        Err(resp) => return resp,
    };
    let invoice_id = body
        .get("data")
        .and_then(Value::as_object)
        .and_then(|d| d.get("paymentProviderInvoiceId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(invoice_id) = invoice_id else {
        return thrown(StatusCode::BAD_REQUEST, "Invoice ID not found");
    };

    let existing = match provider.get_invoice(&cid, invoice_id).await {
        Ok(inv) => inv,
        Err(err) => return billing_error_response(err, &headers),
    };
    if existing.customer_id != cid {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Invoice does not belong to this project.",
        );
    }

    let now = Utc::now();
    match provider
        .pay_invoice_with_options(&cid, invoice_id, true)
        .await
    {
        Ok(paid) => {
            if paid.status == "open" {
                if let Some(pi_id) = provider
                    .get_invoice(&cid, invoice_id)
                    .await
                    .ok()
                    .and_then(|i| i.payment_intent_id)
                {
                    if let Some(resp) = resolve_open_invoice_payment_intent(
                        &state,
                        provider.as_ref(),
                        project_id,
                        &cid,
                        invoice_id,
                        &pi_id,
                        now,
                        false,
                    )
                    .await
                    {
                        return resp;
                    }
                }
            }
            finish_settled_invoice_payment(
                &state,
                provider.as_ref(),
                project_id,
                &cid,
                invoice_id,
                &paid.status,
                now,
            )
            .await;
            (StatusCode::OK, Json(json!({ "status": paid.status }))).into_response()
        }
        Err(payment_err) => {
            if let Ok(inv) = provider.get_invoice(&cid, invoice_id).await {
                if inv.status == "paid" {
                    finish_settled_invoice_payment(
                        &state,
                        provider.as_ref(),
                        project_id,
                        &cid,
                        invoice_id,
                        "paid",
                        now,
                    )
                    .await;
                    return (StatusCode::OK, Json(json!({ "status": "paid" }))).into_response();
                }
                if inv.status == "open" {
                    if let Some(pi_id) = inv.payment_intent_id.as_deref() {
                        if let Some(resp) = resolve_open_invoice_payment_intent(
                            &state,
                            provider.as_ref(),
                            project_id,
                            &cid,
                            invoice_id,
                            pi_id,
                            now,
                            true,
                        )
                        .await
                        {
                            return resp;
                        }
                    }
                    if is_pending_payment_refusal(&payment_err) {
                        finish_settled_invoice_payment(
                            &state,
                            provider.as_ref(),
                            project_id,
                            &cid,
                            invoice_id,
                            "open",
                            now,
                        )
                        .await;
                        return (StatusCode::OK, Json(json!({ "paymentProcessing": true })))
                            .into_response();
                    }
                }
            }
            match payment_err {
                BillingError::StripeApi { message, .. } => thrown(
                    StatusCode::BAD_REQUEST,
                    &format_payment_not_completed_message(&message),
                ),
                other => billing_error_response(other, &headers),
            }
        }
    }
}

async fn pg_billing_webhook(
    State(state): State<Arc<PgBillingApiState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if !state.is_billing_enabled {
        return (
            StatusCode::OK,
            Json(json!({ "message": "Billing is not enabled" })),
        )
            .into_response();
    }
    if state.webhook_secret.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Billing webhook secret is not configured",
        );
    }
    let Some(signature) = headers
        .get("stripe-signature")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
    else {
        return thrown(StatusCode::BAD_REQUEST, "Missing Stripe signature header");
    };
    if raw_body.is_empty() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Missing raw body for webhook verification",
        );
    }
    let now = Utc::now();
    let event = verify_stripe_webhook_signature(
        &raw_body,
        signature,
        &state.webhook_secret,
        now.timestamp(),
    )
    .ok()
    .and_then(|_| serde_json::from_slice::<StripeWebhookEvent>(&raw_body).ok());
    let Some(event) = event else {
        tracing::error!("A Stripe webhook was refused: not signed by Stripe, or not an event.");
        return unexplained(&headers);
    };

    let obj = &event.data["object"];
    let webhook_customer_id = obj["customer"]
        .as_str()
        .or_else(|| event.data["previous_attributes"]["customer"].as_str());
    let project_id_for_event = match webhook_customer_id {
        Some(cid) => state
            .store
            .find_project_by_customer_id(cid)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    let raw_created = serde_json::from_slice::<Value>(&raw_body)
        .ok()
        .and_then(|v| v["created"].as_i64());

    // Report marketing events without ever failing the webhook.
    state
        .marketing_events
        .report_stripe_webhook(&event, raw_created, project_id_for_event)
        .await;

    let outcome = match event.event_type.as_str() {
        t if SUBSCRIPTION_STATUS_WEBHOOK_EVENTS.contains(&t) => {
            if let Some(provider) = state.provider.as_deref() {
                let sync_res = match state
                    .store
                    .sync_from_webhook_event(&event, provider, now)
                    .await
                {
                    Ok(res) => res,
                    Err(err) => {
                        let event_id = &event.id;
                        tracing::error!(
                            "SubscriptionStatusSync database error for {event_id}: {err}"
                        );
                        count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                        return unexplained(&headers);
                    }
                };
                if matches!(t, "invoice.paid" | "invoice.payment_failed") {
                    if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                        tracing::error!("Applying invoice row from webhook failed: {err}");
                        count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                        return unexplained(&headers);
                    }
                }
                if sync_res.subscriptions_found > 0 {
                    BillingWebhookOutcome::Processed
                } else {
                    BillingWebhookOutcome::Ignored
                }
            } else {
                if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                    tracing::error!("Applying Stripe webhook event to PostgreSQL failed: {err}");
                    count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                    return unexplained(&headers);
                }
                BillingWebhookOutcome::Processed
            }
        }
        "payment_method.attached" | "payment_method.detached" => {
            if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                tracing::error!("Applying payment method webhook event failed: {err}");
                count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                return unexplained(&headers);
            }
            if let Some(cid) = webhook_customer_id {
                if let Some(provider) = state.provider.as_deref() {
                    if let Err(err) = state
                        .payg()
                        .refresh_kept_payment_method(cid, provider, now)
                        .await
                    {
                        tracing::error!("Refreshing kept payment method failed for {cid}: {err}");
                        BillingWebhookOutcome::Error
                    } else {
                        BillingWebhookOutcome::Processed
                    }
                } else {
                    if let Some(pid) = project_id_for_event {
                        state.payg().invalidate(pid).await;
                    }
                    BillingWebhookOutcome::Processed
                }
            } else {
                BillingWebhookOutcome::Ignored
            }
        }
        "invoice.finalized" => {
            handle_invoice_finalized_webhook(&state, &event, now).await;
            BillingWebhookOutcome::Processed
        }
        _ => {
            if let Err(err) = state.store.apply_webhook_event(&event, now).await {
                tracing::error!("Applying Stripe webhook event to PostgreSQL failed: {err}");
                count_billing_webhook(&event.event_type, BillingWebhookOutcome::Error);
                return unexplained(&headers);
            }
            BillingWebhookOutcome::Processed
        }
    };
    count_billing_webhook(&event.event_type, outcome);

    (StatusCode::OK, Json(json!({ "received": true }))).into_response()
}

async fn handle_invoice_finalized_webhook(
    state: &PgBillingApiState,
    event: &StripeWebhookEvent,
    now: DateTime<Utc>,
) {
    let obj = &event.data["object"];
    let Some(customer_id) = obj["customer"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let Some(invoice_id) = obj["id"].as_str().filter(|s| !s.is_empty()) else {
        return;
    };
    let (Some(provider), Some(mailer)) = (state.provider.as_deref(), state.mailer.as_deref())
    else {
        return;
    };
    let should_send = match provider.should_send_invoices_by_email(customer_id).await {
        Ok(flag) => flag,
        Err(err) => {
            let msg = format!("should_send_invoices_by_email failed for {customer_id}: {err}");
            tracing::error!("{msg}");
            return;
        }
    };
    if !should_send {
        return;
    }

    let (project_id, finance_emails) = match state
        .store
        .find_project_finance_email_by_customer_id(customer_id)
        .await
    {
        Ok(Some((pid, raw_email))) => (
            Some(pid),
            raw_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default(),
        ),
        _ => (None, Vec::new()),
    };

    let details = StripeInvoiceEmailDetails {
        id: invoice_id.to_string(),
        number: obj["number"].as_str().map(str::to_string),
        created: obj["created"].as_i64().filter(|ts| *ts != 0),
        amount_due: obj["amount_due"].as_i64().unwrap_or(0),
        currency: obj["currency"].as_str().unwrap_or("usd").to_string(),
        invoice_pdf: obj["invoice_pdf"].as_str().map(str::to_string),
        description: obj["description"].as_str().map(str::to_string),
        customer_email: obj["customer_email"].as_str().map(str::to_string),
        customer_id: Some(customer_id.to_string()),
    };
    let _ = send_invoice_email(
        mailer,
        &details,
        &finance_emails,
        project_id,
        &state.dashboard_url,
        now,
    )
    .await;
}

async fn pg_pay_as_you_go_status(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
) -> Response {
    let session = match caller.signed_in().await {
        Ok(session) => session,
        Err(refusal) => return refusal,
    };
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "Project ID is required");
    };
    if !session.is_project_member() && !session.is_master_admin() {
        return thrown(
            StatusCode::BAD_REQUEST,
            "You do not have access to this project",
        );
    }
    if !state.is_billing_enabled {
        return (StatusCode::OK, Json(json!({ "isAllowed": true }))).into_response();
    }
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    match state
        .payg()
        .can_use_pay_as_you_go(project_id, true, state.provider.as_deref(), Utc::now())
        .await
    {
        Ok(is_allowed) => {
            (StatusCode::OK, Json(json!({ "isAllowed": is_allowed }))).into_response()
        }
        Err(err) => {
            tracing::error!(%err, "Reading pay-as-you-go status failed");
            thrown(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read billing status",
            )
        }
    }
}

async fn pg_customer_balance(
    State(state): State<Arc<PgBillingApiState>>,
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
    let Some(pid_raw) = session.project_id() else {
        return thrown(StatusCode::BAD_REQUEST, "findOneById.id is required");
    };
    let project_id = Uuid::parse_str(pid_raw).unwrap_or_default();
    let customer_id = match state.store.get_project_billing(project_id).await {
        Ok(Some(rec)) => rec.customer_id,
        Ok(None) => None,
        Err(err) => {
            tracing::error!(%err, "Reading project billing row failed");
            return unexplained(&headers);
        }
    };
    let Some(cid) = customer_id else {
        return thrown(
            StatusCode::BAD_REQUEST,
            "Payment Provider customer not found",
        );
    };
    let Some(provider) = state.provider.as_ref() else {
        return unexplained(&headers);
    };
    match provider.get_customer_balance(&cid).await {
        Ok(balance_in_cents) => (
            StatusCode::OK,
            Json(json!({ "balance": balance_in_cents as f64 / 100.0 })),
        )
            .into_response(),
        Err(BillingError::InvalidInput(message)) => thrown(StatusCode::BAD_REQUEST, &message),
        Err(err) => {
            tracing::error!(error = %err, "Reading a project's Stripe balance failed.");
            unexplained(&headers)
        }
    }
}

/// Static [`ServerMeteredPlan`] carrying one product's Stripe price ID for initial
/// subscription creation and reactivation.
#[derive(Debug, Clone)]
struct StaticMeteredPlan {
    price: MeteredPlanPrice,
}

#[async_trait]
impl ServerMeteredPlan for StaticMeteredPlan {
    fn price(&self) -> MeteredPlanPrice {
        self.price.clone()
    }

    async fn report_quantity_to_billing_provider(
        &self,
        _project_id: &str,
        _options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

fn build_initial_metered_plans(settings: &BillingSettings) -> Vec<Arc<dyn ServerMeteredPlan>> {
    let svc = BillingService::new(settings.clone(), None);
    ProductType::ALL
        .into_iter()
        .map(|pt| {
            Arc::new(StaticMeteredPlan {
                price: svc.metered_plan(pt),
            }) as Arc<dyn ServerMeteredPlan>
        })
        .collect()
}

/// Node's telemetry usage cost formula (`$0.10/GB` for 15-day retention, 7-day minimum,
/// `$0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
pub fn calculate_telemetry_usage_cost_usd(
    data_ingested_in_gb: f64,
    retention_days: i32,
    is_billable: bool,
) -> f64 {
    if !is_billable || !data_ingested_in_gb.is_finite() || data_ingested_in_gb <= 0.0 {
        return 0.0;
    }
    let effective_days = f64::from(retention_days.max(7));
    data_ingested_in_gb * 0.10 * (effective_days / 15.0)
}

/// Monthly spend alert milestones in USD (`ee/Server/Billing/TelemetrySpendAlertService.ts`).
pub const TELEMETRY_SPEND_ALERT_MILESTONES_USD: &[f64] =
    &[50.0, 200.0, 500.0, 1000.0, 2500.0, 5000.0];

/// Minimum daily spend in USD before a daily 3x spike alert fires.
pub const TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD: f64 = 25.0;

/// Minimum trailing 7-day baseline daily spend in USD for a spike alert.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD: f64 = 1.0;

/// Minimum prior days with positive spend in the trailing 7-day baseline window.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS: usize = 3;

/// Spike ratio threshold (`latest_day >= 3x baseline`).
pub const TELEMETRY_SPEND_SPIKE_MULTIPLIER: f64 = 3.0;

/// One daily telemetry billing row input to [`evaluate_telemetry_spend_alert`].
#[derive(Debug, Clone)]
pub struct TelemetrySpendRow {
    /// UTC date string `YYYY-MM-DD`.
    pub utc_day: String,
    /// Product type (`Logs`, `Traces`, `Metrics`, etc.).
    pub product_type: String,
    /// Total cost in USD.
    pub total_cost_in_usd: f64,
}

/// Evaluated spend-alert triggers for a project (`#14484` Finding 1).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySpendEvaluation {
    /// Current UTC month key `YYYY-MM`.
    pub month_key: String,
    /// Total month-to-date cost in USD.
    pub month_to_date_usd: f64,
    /// Highest crossed milestone in USD this month, if any.
    pub milestone_usd: Option<f64>,
    /// Daily spike trigger `(latest_day, latest_day_usd, baseline_daily_usd)`, if any.
    pub spike: Option<(String, f64, f64)>,
    /// Product with the highest month-to-date cost, if any.
    pub top_signal: Option<String>,
}

/// Evaluates monthly milestone and 3x daily spike spend alerts from `rows`
/// (Node's `evaluateTelemetrySpendAlert`, `#14484` Finding 1).
pub fn evaluate_telemetry_spend_alert(
    rows: &[TelemetrySpendRow],
    now: DateTime<Utc>,
) -> TelemetrySpendEvaluation {
    let month_key = now.format("%Y-%m").to_string();
    let month_prefix = format!("{month_key}-");
    let mut cost_by_day: BTreeMap<String, f64> = BTreeMap::new();
    let mut signal_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut month_to_date_usd = 0.0f64;

    for row in rows {
        if !row.total_cost_in_usd.is_finite() || row.total_cost_in_usd <= 0.0 {
            continue;
        }
        *cost_by_day.entry(row.utc_day.clone()).or_insert(0.0) += row.total_cost_in_usd;
        if row.utc_day.starts_with(&month_prefix) {
            month_to_date_usd += row.total_cost_in_usd;
            *signal_totals.entry(row.product_type.clone()).or_insert(0.0) += row.total_cost_in_usd;
        }
    }

    let milestone_usd = TELEMETRY_SPEND_ALERT_MILESTONES_USD
        .iter()
        .copied()
        .rfind(|&m| month_to_date_usd >= m);

    let top_signal = signal_totals
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k);

    let latest_month_day = cost_by_day
        .keys()
        .rfind(|d| d.starts_with(&month_prefix))
        .cloned();

    let spike = latest_month_day.and_then(|latest_day| {
        let latest_cost = cost_by_day.get(&latest_day).copied().unwrap_or(0.0);
        let latest_date = chrono::NaiveDate::parse_from_str(&latest_day, "%Y-%m-%d").ok()?;
        let window_start = (latest_date - ChronoDuration::days(7))
            .format("%Y-%m-%d")
            .to_string();
        let prior: Vec<f64> = cost_by_day
            .iter()
            .filter(|(d, c)| {
                d.as_str() >= window_start.as_str() && d.as_str() < latest_day.as_str() && **c > 0.0
            })
            .map(|(_, c)| *c)
            .collect();
        if prior.len() < TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS {
            return None;
        }
        let baseline = prior.iter().sum::<f64>() / prior.len() as f64;
        (latest_cost >= TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD
            && baseline >= TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD
            && latest_cost >= baseline * TELEMETRY_SPEND_SPIKE_MULTIPLIER)
            .then_some((latest_day, latest_cost, baseline))
    });

    TelemetrySpendEvaluation {
        month_key,
        month_to_date_usd,
        milestone_usd,
        spike,
        top_signal,
    }
}

impl PgBillingStore {
    /// Evaluates and emails telemetry spend alerts (`TelemetrySpendAlert.hbs`) to project
    /// owners and `Project.financeAccountingEmail`, deduplicated via `cache` (`#14484` #1).
    pub async fn send_telemetry_spend_alerts_for_project(
        &self,
        project_id: Uuid,
        mailer: &dyn BillingMailer,
        cache: Option<&dyn CacheBackend>,
        dashboard_url: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let project_meta: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT name, "financeAccountingEmail" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_name, finance_email)) = project_meta else {
            return Ok(0);
        };

        let lookback_start = (now - ChronoDuration::days(40))
            .format("%Y-%m-%d")
            .to_string();
        let db_rows: Vec<(String, String, f64)> = sqlx::query_as(
            r#"SELECT day, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND day >= $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&lookback_start)
        .fetch_all(&self.pool)
        .await?;
        let spend_rows: Vec<TelemetrySpendRow> = db_rows
            .into_iter()
            .map(
                |(utc_day, product_type, total_cost_in_usd)| TelemetrySpendRow {
                    utc_day,
                    product_type,
                    total_cost_in_usd,
                },
            )
            .collect();
        let eval = evaluate_telemetry_spend_alert(&spend_rows, now);
        if eval.milestone_usd.is_none() && eval.spike.is_none() {
            return Ok(0);
        }

        let mut recipients: Vec<String> = self
            .find_project_owners(project_id)
            .await?
            .into_iter()
            .map(|(_, email)| email.to_ascii_lowercase())
            .collect();
        if let Some(fin) = finance_email.as_deref() {
            for addr in parse_email_list(fin) {
                let lower = addr.to_ascii_lowercase();
                if !recipients.contains(&lower) {
                    recipients.push(lower);
                }
            }
        }
        let base = dashboard_url.trim_end_matches('/');
        let usage_link = format!("{base}/dashboard/{project_id}/settings/usage-history");
        let billing_link = format!("{base}/dashboard/{project_id}/settings/billing");
        let mut sent = 0u64;

        let mut alerts: Vec<(String, Duration, String, String)> = Vec::new();
        if let Some(threshold) = eval.milestone_usd {
            let dedup = format!(
                "Billing.TelemetrySpendAlert:milestone:{project_id}:{}:{threshold:.0}",
                eval.month_key
            );
            let subject =
                format!("[{project_name}] Telemetry spend reached ${threshold:.0} this month");
            let summary = format!(
                "{project_name} reached ${:.2} in month-to-date telemetry spend (milestone: ${threshold:.0}).",
                eval.month_to_date_usd
            );
            alerts.push((dedup, Duration::from_secs(45 * 86_400), subject, summary));
        }
        if let Some((day, latest_usd, baseline_usd)) = eval.spike {
            let dedup = format!("Billing.TelemetrySpendAlert:spike:{project_id}:{day}");
            let subject = format!("[{project_name}] Unusual telemetry spend spike on {day}");
            let summary = format!(
                "{project_name} spent ${latest_usd:.2} on {day}, more than 3x its trailing daily average (${baseline_usd:.2})."
            );
            alerts.push((dedup, Duration::from_secs(14 * 86_400), subject, summary));
        }

        for (dedup_key, ttl, subject, summary) in alerts {
            if let Some(c) = cache {
                if c.get(&dedup_key).await.ok().flatten().is_some() {
                    continue;
                }
                let _ = c.set(&dedup_key, "1".to_string(), ttl).await;
            }
            for email in &recipients {
                let mut vars = Map::new();
                vars.insert(
                    "projectName".to_string(),
                    Value::String(project_name.clone()),
                );
                vars.insert("title".to_string(), Value::String(subject.clone()));
                vars.insert("summary".to_string(), Value::String(summary.clone()));
                vars.insert(
                    "monthToDateSpend".to_string(),
                    Value::String(format!("${:.2}", eval.month_to_date_usd)),
                );
                vars.insert(
                    "topSignal".to_string(),
                    Value::String(eval.top_signal.clone().unwrap_or_default()),
                );
                vars.insert("usageLink".to_string(), Value::String(usage_link.clone()));
                vars.insert(
                    "billingLink".to_string(),
                    Value::String(billing_link.clone()),
                );
                let _ = mailer
                    .send_template(
                        email,
                        &subject,
                        "TelemetrySpendAlert.hbs",
                        vars,
                        Some(project_id),
                    )
                    .await;
                sent += 1;
            }
        }
        Ok(sent)
    }

    /// One-off repair pass for OneUptime Cloud projects created without a Stripe customer
    /// (`#14483` Finding 1): creates customer + flat-fee & metered subscriptions and writes
    /// only billing columns on `"Project"`.
    pub async fn repair_projects_missing_stripe_customer(
        &self,
        billing_service: &BillingService,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return Ok(0);
        };
        type MissingCustomerRow = (Uuid, String, Option<String>, Option<String>, Option<String>);
        let rows: Vec<MissingCustomerRow> = sqlx::query_as(
            r#"SELECT _id, name, "paymentProviderPlanId", "createdOwnerEmail", "paymentProviderPromoCode"
               FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND "billingMarketplace" IS NULL
                 AND "paymentProviderPlanId" IS NOT NULL
                 AND ("paymentProviderCustomerId" IS NULL OR TRIM("paymentProviderCustomerId") = '')
               ORDER BY "createdAt" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;

        let metered_plans = build_initial_metered_plans(billing_settings);
        let mut repaired = 0u64;
        for (pid, name, plan_id_opt, owner_email_opt, promo_opt) in rows {
            let Some(plan_id) = plan_id_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(plan) = plans.by_id(plan_id) else {
                continue;
            };
            let pid_str = pid.to_string();
            let customer_id = match provider
                .create_customer(NewCustomer {
                    name: &name,
                    id: &pid_str,
                    email: owner_email_opt.as_deref().unwrap_or_default(),
                })
                .await
            {
                Ok(cid) => cid,
                Err(err) => {
                    tracing::error!(project_id = %pid, %err, "repair_projects_missing_stripe_customer: create_customer failed");
                    continue;
                }
            };
            let _ = sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderCustomerId" = $2, "planName" = $3, "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(&customer_id)
            .bind(plan.name())
            .execute(&self.pool)
            .await;

            match provider
                .subscribe_to_plan(SubscribeToPlan {
                    project_id: &pid_str,
                    customer_id: &customer_id,
                    server_metered_plans: &metered_plans,
                    plan,
                    quantity: 1,
                    is_yearly: plans.is_yearly_plan(plan_id),
                    trial: Trial::PlansTrial,
                    default_payment_method_id: None,
                    promo_code: promo_opt.as_deref(),
                })
                .await
            {
                Ok(sub) => {
                    sqlx::query(
                        r#"UPDATE "Project"
                           SET "paymentProviderSubscriptionId" = $2,
                               "paymentProviderMeteredSubscriptionId" = $3,
                               "paymentProviderSubscriptionSeats" = 1,
                               "trialEndsAt" = $4,
                               "updatedAt" = NOW()
                           WHERE _id = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(pid)
                    .bind(&sub.subscription_id)
                    .bind(&sub.metered_subscription_id)
                    .bind(sub.trial_ends_at)
                    .execute(&self.pool)
                    .await
                    .map_err(billing_err_str)?;
                    repaired += 1;
                }
                Err(err) => {
                    tracing::error!(project_id = %pid, %err, "repair_projects_missing_stripe_customer: subscribe_to_plan failed");
                }
            }
        }
        Ok(repaired)
    }

    /// Extends a project's trial via Node's 3-step `extend_trial_to_date` and updates ONLY
    /// the trial/status columns on `"Project"` (`#14484` Findings 5 & 7).
    pub async fn extend_project_trial(
        &self,
        project_id: Uuid,
        trial_ends_at: DateTime<Utc>,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        let Some((sub_id_opt, metered_sub_id_opt)) = row else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        let sub_id = sub_id_opt
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BillingError::BadData("Subscription not found.".to_string()))?;

        provider
            .extend_trial_to_date(ExtendTrialRequest {
                subscription_id: &sub_id,
                metered_subscription_id: metered_sub_id_opt.as_deref().filter(|s| !s.is_empty()),
                trial_ends_at,
                now,
            })
            .await?;

        sqlx::query(
            r#"UPDATE "Project"
               SET "trialEndsAt" = $2,
                   "paymentProviderSubscriptionStatus" = 'trialing',
                   "paymentProviderMeteredSubscriptionStatus" = CASE
                       WHEN "paymentProviderMeteredSubscriptionId" IS NOT NULL THEN 'trialing'
                       ELSE "paymentProviderMeteredSubscriptionStatus"
                   END,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(trial_ends_at)
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        Ok(trial_ends_at)
    }
}

impl PgNotificationRechargeService {
    /// Atomically charges and credits a project's AI credit balance under the project's
    /// distributed lock (`#14484` Finding 7).
    pub async fn recharge_ai_balance(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        let held = self
            .semaphore
            .lock(LockRequest {
                namespace: NOTIFICATION_RECHARGE_LOCK_NAMESPACE.to_string(),
                key: format!("ai-{}", req.project_id),
                lock_timeout: Some(Duration::from_secs(30)),
                acquire_timeout: Some(self.lock_acquire_timeout),
                ..LockRequest::default()
            })
            .await
            .map_err(|err| BillingError::ServiceUnavailable(err.to_string()))?;

        let result = self.recharge_ai_balance_locked(req, provider).await;
        let _ = self.semaphore.release(&held).await;
        result
    }

    async fn recharge_ai_balance_locked(
        &self,
        req: NotificationRechargeRequest,
        provider: &dyn BillingProvider,
    ) -> Result<i64, BillingError> {
        if !req.amount_in_usd.is_finite() || req.amount_in_usd <= 0.0 {
            return Err(BillingError::BadData("Invalid recharge amount".to_string()));
        }
        type AiProjRow = (Option<String>, Option<String>, Option<bool>, Option<String>);
        let row: Option<AiProjRow> = sqlx::query_as(
            r#"SELECT "paymentProviderCustomerId", "billingMarketplace",
                      "sendInvoicesByEmail", "financeAccountingEmail"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(req.project_id)
        .fetch_optional(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;
        let Some((customer_id, marketplace, send_invoices, finance_email)) = row else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        let pid_str = req.project_id.to_string();
        if marketplace.is_some() {
            provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: &pid_str,
                    balance_type: MarketplaceBalanceType::Ai,
                    amount_in_usd: req.amount_in_usd,
                    is_automatic: req.is_automatic,
                })
                .await?;
        } else {
            let cid = customer_id.filter(|s| !s.is_empty()).ok_or_else(|| {
                BillingError::BadData("Payment Provider customer not found".to_string())
            })?;
            let finance_emails = finance_email
                .as_deref()
                .map(parse_email_list)
                .unwrap_or_default();
            let refs: Vec<&str> = finance_emails.iter().map(String::as_str).collect();
            provider
                .generate_invoice_and_charge_customer_with_email(
                    InvoiceCharge {
                        customer_id: &cid,
                        item_text: "AI Balance Recharge",
                        amount_in_usd: req.amount_in_usd,
                    },
                    Some(InvoiceEmailOptions {
                        send_invoice_by_email: send_invoices.unwrap_or(false),
                        recipient_emails: &refs,
                        project_id: Some(&pid_str),
                    }),
                )
                .await?;
        }

        let added_cents = (req.amount_in_usd * 100.0).round() as i64;
        let new_balance: i64 = sqlx::query_scalar(
            r#"UPDATE "Project"
               SET "aiCurrentBalanceInUSDCents" = COALESCE("aiCurrentBalanceInUSDCents", 0) + $2,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL
               RETURNING "aiCurrentBalanceInUSDCents"::bigint"#,
        )
        .bind(req.project_id)
        .bind(added_cents)
        .fetch_one(&self.store.pool)
        .await
        .map_err(pg_billing_err)?;
        Ok(new_balance)
    }
}

/// `POST /api/reseller-plan/action/:resellerId` (Node's `ResellerPlanAPI.ts`, `#14484` #10):
/// supports `activate` (Stripe 100% coupon + `PromoCode` creation), `enhance_tier`,
/// `reduce_tier`, and `refund`.
async fn pg_reseller_plan_action(
    State(state): State<Arc<PgBillingApiState>>,
    AxumPath(reseller_id): AxumPath<String>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    if let Err(refusal) = caller.signed_in().await {
        return refusal;
    }
    let body = parse_optional_json_object(&raw_body);
    let action = body
        .get("action")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let plan_id = body
        .get("plan_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let license_key = body
        .get("uuid")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    if action.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid action.");
    }
    if plan_id.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid reseller plan id.");
    }
    if license_key.is_empty() {
        return thrown(StatusCode::BAD_REQUEST, "Invalid license key.");
    }

    match execute_reseller_plan_action(
        &state,
        &reseller_id,
        action,
        plan_id,
        license_key,
        &body,
        &headers,
    )
    .await
    {
        Ok(resp) => resp,
        Err(err) => {
            tracing::error!(%err, "Reseller plan action failed");
            unexplained(&headers)
        }
    }
}

async fn execute_reseller_plan_action(
    state: &PgBillingApiState,
    reseller_id: &str,
    action: &str,
    plan_id: &str,
    license_key: &str,
    body: &Map<String, Value>,
    headers: &HeaderMap,
) -> Result<Response, sqlx::Error> {
    type ResellerPlanRow = (Uuid, Uuid, String, Option<i32>, Option<i32>, String);
    let plan_row: Option<ResellerPlanRow> = sqlx::query_as(
        r#"SELECT rp._id, rp."resellerId", r."resellerId", rp."monitorLimit",
                  rp."teamMemberLimit", rp."planType"
           FROM "ResellerPlan" rp
           INNER JOIN "Reseller" r ON r._id = rp."resellerId" AND r."deletedAt" IS NULL
           WHERE rp."planId" = $1 AND rp."deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(plan_id)
    .fetch_optional(&state.store.pool)
    .await?;

    let Some((rp_id, reseller_obj_id, row_reseller_id, monitor_limit, seat_limit, plan_type)) =
        plan_row
    else {
        return Ok(thrown(StatusCode::BAD_REQUEST, "Invalid reseller plan id."));
    };
    if row_reseller_id != reseller_id {
        return Ok(thrown(
            StatusCode::BAD_REQUEST,
            &format!("This plan does not belong to reseller: {reseller_id}"),
        ));
    }

    match action {
        "activate" => {
            let activation_email = body
                .get("activation_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|e| is_valid_email(e))
                .unwrap_or_default();
            if activation_email.is_empty() {
                return Ok(thrown(StatusCode::BAD_REQUEST, "Invalid activation email."));
            }
            let Some(provider) = state.provider.as_ref() else {
                return Ok(thrown(
                    StatusCode::BAD_REQUEST,
                    "Billing is not enabled for this server",
                ));
            };
            let coupon_id = match provider
                .create_coupon(ResellerCouponRequest {
                    name: reseller_id,
                    percent_off: 100.0,
                    max_redemptions: Some(2),
                    duration_in_months: Some(12 * 20),
                })
                .await
            {
                Ok(id) => id,
                Err(err) => return Ok(billing_error_response(err, headers)),
            };
            sqlx::query(
                r#"INSERT INTO "PromoCode"
                   (_id, version, "promoCodeId", "resellerId", "resellerPlanId",
                    "userEmail", "planType", "resellerLicenseId", "isPromoCodeUsed")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, $7, false)"#,
            )
            .bind(Uuid::new_v4())
            .bind(&coupon_id)
            .bind(reseller_obj_id)
            .bind(rp_id)
            .bind(activation_email)
            .bind(&plan_type)
            .bind(license_key)
            .execute(&state.store.pool)
            .await?;
            let base = state.dashboard_url.trim_end_matches('/');
            let redirect_url = format!(
                "{base}/accounts/register?email={activation_email}&promoCode={coupon_id}&partnerId={reseller_id}"
            );
            Ok((
                StatusCode::CREATED,
                Json(json!({
                    "message": "product activated",
                    "redirect_url": redirect_url,
                })),
            )
                .into_response())
        }
        "enhance_tier" | "reduce_tier" => {
            let r = sqlx::query(
                r#"UPDATE "Project"
                   SET "activeMonitorsLimit" = $3,
                       "seatLimit" = $4,
                       "resellerPlanId" = $5,
                       "updatedAt" = NOW()
                   WHERE "resellerLicenseId" = $1
                     AND "resellerId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(license_key)
            .bind(reseller_obj_id)
            .bind(monitor_limit)
            .bind(seat_limit)
            .bind(rp_id)
            .execute(&state.store.pool)
            .await?;
            if r.rows_affected() > 0 {
                Ok((
                    StatusCode::OK,
                    Json(json!({
                        "message": if action == "enhance_tier" { "product enhanced" } else { "product reduced" }
                    })),
                )
                    .into_response())
            } else {
                Ok(thrown(
                    StatusCode::BAD_REQUEST,
                    "Project not found with this license key",
                ))
            }
        }
        "refund" => {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "deletedAt" = NOW(), "updatedAt" = NOW()
                   WHERE "resellerLicenseId" = $1
                     AND "resellerId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(license_key)
            .bind(reseller_obj_id)
            .execute(&state.store.pool)
            .await?;
            Ok((
                StatusCode::OK,
                Json(json!({ "message": "product refunded" })),
            )
                .into_response())
        }
        _ => Ok(thrown(StatusCode::BAD_REQUEST, "Invalid action.")),
    }
}

const CLAIM_RELEASE_FAILED: &str =
    "Failed to release TelemetryUsageBilling claim after provider refusal";

fn format_claim_release_outcome(
    provider_err: &str,
    release_err: Option<sqlx::Error>,
    project_id: Uuid,
    report_id: Uuid,
) -> String {
    match release_err {
        None => provider_err.to_string(),
        Some(db_err) => {
            tracing::error!(%db_err, %project_id, %report_id, "{CLAIM_RELEASE_FAILED}");
            format!("{provider_err}; failed to release billing claim: {db_err}")
        }
    }
}

fn log_billing_error(message: &str) {
    tracing::error!("{message}");
}

#[cfg(test)]
mod claim_release_tests {
    use super::*;

    #[test]
    fn claim_release_error_is_preserved_not_dropped() {
        let pid = Uuid::nil();
        let rid = Uuid::nil();
        assert_eq!(
            format_claim_release_outcome("stripe refused", None, pid, rid),
            "stripe refused"
        );
        let combined = format_claim_release_outcome(
            "stripe refused",
            Some(sqlx::Error::RowNotFound),
            pid,
            rid,
        );
        assert!(combined.contains("stripe refused"));
        assert!(combined.contains("failed to release billing claim"));
    }

    #[test]
    fn metered_report_tuning_reads_defaults_overrides_and_fallbacks() {
        let empty = EnvSource::from_pairs::<_, &str, &str>([]);
        assert_eq!(
            MeteredReportTuning::from_env(&empty),
            MeteredReportTuning::default()
        );

        let custom = EnvSource::from_pairs([
            ("BILLING_METERED_REPORT_CONCURRENCY", "12"),
            ("BILLING_STRIPE_MIN_INTERVAL_MS", "0"),
        ]);
        assert_eq!(
            MeteredReportTuning::from_env(&custom),
            MeteredReportTuning {
                concurrency: 12,
                stripe_min_interval: Duration::ZERO,
            }
        );

        let invalid = EnvSource::from_pairs([
            ("BILLING_METERED_REPORT_CONCURRENCY", "0"),
            ("BILLING_STRIPE_MIN_INTERVAL_MS", "-5"),
        ]);
        assert_eq!(
            MeteredReportTuning::from_env(&invalid),
            MeteredReportTuning::default()
        );
    }

    #[tokio::test]
    async fn payment_provider_write_pacer_spaces_concurrent_writes_and_skips_when_zero() {
        let unpaced = PaymentProviderWritePacer::new(Duration::ZERO);
        unpaced.before_write().await;
        unpaced.before_write().await;

        let pacer = Arc::new(PaymentProviderWritePacer::new(Duration::from_millis(30)));
        assert!(!format!("{pacer:?}").is_empty());
        let started = Instant::now();
        let (t1, t2, t3) = tokio::join!(
            async {
                pacer.before_write().await;
                started.elapsed()
            },
            async {
                pacer.before_write().await;
                started.elapsed()
            },
            async {
                pacer.before_write().await;
                started.elapsed()
            }
        );
        let mut times = [t1, t2, t3];
        times.sort();
        assert!(
            times[0] < Duration::from_millis(25),
            "first write should not wait: {times:?}"
        );
        assert!(
            times[2] >= Duration::from_millis(50),
            "three writes at 30ms spacing should span >= 50ms: {times:?}"
        );
    }
}
