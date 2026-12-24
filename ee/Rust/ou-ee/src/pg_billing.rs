//! PostgreSQL-backed Enterprise Billing store, `/api/billing/*` & custom billing POST routes,
//! `EnterpriseBillingProvider`, `PgPayAsYouGoService`, `PgNotificationRechargeService`, and
//! all 7 billing reconciliation/reporting jobs over `Project`, `BillingInvoice`,
//! `BillingPaymentMethod`, `PromoCode`, `TeamMember`, `Monitor`, `MonitorProbe`, and
//! `TelemetryUsageBilling`.

use crate::billing::{BillingSettings, SubscriptionPlans, SubscriptionStatus};
use crate::marketplace::CloudMarketplaceKind;
use ou_base_api::session_token::is_valid_email;
use ou_config::EnvSource;
use parking_lot::Mutex as ParkingMutex;
use std::time::{Duration, Instant};

mod mailer_and_provider;
mod payg;
mod routes;
mod store_core;
mod store_metered;
pub use mailer_and_provider::*;
pub use payg::*;
pub use routes::*;
pub use store_core::*;
pub use store_metered::*;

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

/// The statuses of a subscription whose project is served
/// (`SubscriptionStatusUtil.getActiveSubscriptionStatuses`): past due too, for as long as the
/// payment provider goes on trying to collect.
pub const ACTIVE_SUBSCRIPTION_STATUSES: &[&str] = &["active", "trialing", "past_due"];

/// The statuses of a subscription with nothing left to pay (`SETTLED_STATUSES`).
pub(crate) const SETTLED_SUBSCRIPTION_STATUSES: &[&str] = &["active", "trialing"];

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
    if status.is_active() || has_unpaid_invoices {
        status
    } else {
        SubscriptionStatus::Active
    }
}

/// Whether a project whose subscription is `status` is served (`isSubscriptionActive`).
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

/// How long a run of the metered report starts projects for (`METERED_REPORT_RUN_BUDGET_MS`).
const METERED_REPORT_RUN_BUDGET: Duration = Duration::from_secs(45 * 60);

/// How often a run of the metered report keeps how far it got while it works through a page
/// (`METERED_REPORT_SAVE_EVERY_MS`).
const METERED_REPORT_SAVE_EVERY: Duration = Duration::from_secs(15);

/// How long a live check that a project may be charged answers for the writes made on it
/// (`LIVE_AUTHORIZATION_REUSE_WINDOW_IN_MS`).
const LIVE_AUTHORIZATION_REUSED_FOR_MS: i64 = 60_000;

/// Concurrency and Stripe write-pacing settings for `MeteredPlan:ReportTelemetryMeteredPlan`
/// (`#14693`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeteredReportTuning {
    /// Projects reported concurrently within each page (minimum 1, default 5).
    pub concurrency: usize,
    /// Minimum spacing between Stripe metered usage writes across all concurrent workers in
    /// the pass (`Duration::ZERO` disables pacing; default 100 ms).
    pub stripe_min_interval: Duration,
    /// How long a run starts projects for: ten minutes less than the job's time limit, so the
    /// ones in flight get to finish.
    pub run_budget: Duration,
    /// How often a run keeps how far it got while it works through a page.
    pub save_every: Duration,
}

impl Default for MeteredReportTuning {
    fn default() -> Self {
        Self {
            concurrency: DEFAULT_BILLING_METERED_REPORT_CONCURRENCY,
            stripe_min_interval: Duration::from_millis(DEFAULT_BILLING_STRIPE_MIN_INTERVAL_MS),
            run_budget: METERED_REPORT_RUN_BUDGET,
            save_every: METERED_REPORT_SAVE_EVERY,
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
            ..Self::default()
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

#[cfg(test)]
mod claim_release_tests {
    use super::routes::format_claim_release_outcome;
    use super::*;
    use std::sync::Arc;
    use uuid::Uuid;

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
                run_budget: Duration::from_secs(45 * 60),
                save_every: Duration::from_secs(15),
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
