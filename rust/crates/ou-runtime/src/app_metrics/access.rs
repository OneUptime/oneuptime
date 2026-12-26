//! Sign-ins, limits, billing and integrations, as AppMetrics.ts defines them: each sign-in
//! attempt, each request a rate limit refused, and the billing, license, marketplace and
//! connection reads' runs.

use super::{
    counter, gauge, histogram, Metric, BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS,
    OTEL_DEFAULT_HISTOGRAM_BUCKETS,
};

pub static AUTH_ATTEMPT_COUNT: Metric = counter(
    "oneuptime.auth.attempt.count",
    "1",
    &["auth.method", "outcome"],
    "Number of authentication attempts handled by Identity endpoints, partitioned by method and outcome.",
);
pub static RATE_LIMIT_REJECTED_COUNT: Metric = counter(
    "oneuptime.rate_limit.rejected.count",
    "1",
    &["rate_limit.scope", "rate_limit.granularity"],
    "Number of requests refused by Redis-backed rate limiters, partitioned by scope and granularity.",
);
pub static RATE_LIMIT_UNAVAILABLE_COUNT: Metric = counter(
    "oneuptime.rate_limit.unavailable.count",
    "1",
    &[],
    "Number of rate-limit evaluations that failed due to Redis unavailability or unexpected pipeline responses.",
);
pub static CONNECTION_READ_DUE_UNCLAIMED: Metric = histogram(
    "oneuptime.connection_read.due_unclaimed",
    "1",
    &["connection.kind", "reason"],
    OTEL_DEFAULT_HISTOGRAM_BUCKETS,
    "Number of connections due for a scheduled read that a scheduler tick left for the next minute, partitioned by connection kind and the reason the tick stopped.",
);
pub static LICENSE_SYNC_COUNT: Metric = counter(
    "oneuptime.license.sync.count",
    "1",
    &["outcome"],
    "Number of enterprise license sync / user-count report runs, partitioned by outcome.",
);
pub static BILLING_WEBHOOK_COUNT: Metric = counter(
    "oneuptime.billing.webhook.count",
    "1",
    &["billing.event.type", "outcome"],
    "Number of billing provider webhook events processed, partitioned by event type and outcome.",
);
pub static BILLING_METERED_REPORT_COUNT: Metric = counter(
    "oneuptime.billing.metered_report.count",
    "1",
    &["billing.product", "outcome"],
    "Number of metered billing usage reports submitted per product, partitioned by product and outcome.",
);
pub static BILLING_METERED_REPORT_PASS_COUNT: Metric = counter(
    "oneuptime.billing.metered_report.pass.count",
    "1",
    &["event"],
    "Passes of the daily metered usage report over every project, partitioned by event (started, finished).",
);
pub static BILLING_METERED_REPORT_PASS_DURATION: Metric = histogram(
    "oneuptime.billing.metered_report.pass.duration",
    "s",
    &[],
    BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS,
    "How long a pass of the daily metered usage report took, from its start to its last project, over all of its runs.",
);
pub static BILLING_METERED_REPORT_PASS_PROJECTS_LEFT: Metric = gauge(
    "oneuptime.billing.metered_report.pass.projects_left",
    "1",
    &[],
    "Projects the daily metered usage report's pass under way has still to report, as its last run on this server left it.",
);
pub static MARKETPLACE_USAGE_REPORT_COUNT: Metric = counter(
    "oneuptime.marketplace.usage_report.count",
    "1",
    &["marketplace.provider", "outcome"],
    "Number of cloud marketplace usage reports dispatched, partitioned by marketplace provider and outcome.",
);

/// Every metric of the page's sign-ins, limits, billing and integrations table, in its order.
pub static ALL: [&Metric; 11] = [
    &AUTH_ATTEMPT_COUNT,
    &RATE_LIMIT_REJECTED_COUNT,
    &RATE_LIMIT_UNAVAILABLE_COUNT,
    &CONNECTION_READ_DUE_UNCLAIMED,
    &LICENSE_SYNC_COUNT,
    &BILLING_WEBHOOK_COUNT,
    &BILLING_METERED_REPORT_COUNT,
    &BILLING_METERED_REPORT_PASS_COUNT,
    &BILLING_METERED_REPORT_PASS_DURATION,
    &BILLING_METERED_REPORT_PASS_PROJECTS_LEFT,
    &MARKETPLACE_USAGE_REPORT_COUNT,
];

/// Every sign-in, rate-limit, integration-read, license, billing and marketplace metric
/// is recorded.
pub static NOT_RECORDED: [&Metric; 0] = [];

/// How a sign-in attempt was made (`auth.method`, Node's `AuthMetricMethod`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    /// An email and its password.
    Password,
    /// A passkey.
    Passkey,
    /// A link sent by email.
    MagicLink,
    /// A new account.
    SignUp,
    /// A session's refresh token.
    RefreshToken,
}

impl AuthMethod {
    /// The method as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Passkey => "passkey",
            Self::MagicLink => "magic_link",
            Self::SignUp => "signup",
            Self::RefreshToken => "refresh_token",
        }
    }
}

/// Counts one sign-in attempt answered with `status_code` (`trackAuthAttempt`): `success`
/// for 2xx and 3xx, `failure` for anything else.
pub fn count_auth_attempt(method: AuthMethod, status_code: u16) {
    let outcome = if (200..400).contains(&status_code) {
        "success"
    } else {
        "failure"
    };
    AUTH_ATTEMPT_COUNT.add(
        1.0,
        &[("auth.method", method.as_str()), ("outcome", outcome)],
    );
}

/// Which count of a client refused it (`rate_limit.granularity`): its address, its IPv6
/// `/64`, or a fixed count of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RateLimitGranularity {
    /// The client's address.
    Address,
    /// The IPv6 `/64` it is in.
    Ipv6Network,
    /// A count that is not the client's address (an account, a key).
    Fixed,
}

impl RateLimitGranularity {
    /// The granularity as Node counts it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Ipv6Network => "ipv6_network",
            Self::Fixed => "fixed",
        }
    }
}

/// Counts a request a rate limit refused (`ClientRateLimitCounter.recordRefusal`): by the
/// limit's scope, cut to 64 characters as Node cut it, and its granularity.
pub fn count_rate_limit_refusal(scope: &str, granularity: RateLimitGranularity) {
    let scope = if scope.is_empty() { "unknown" } else { scope };
    let scope: String = scope.chars().take(64).collect();
    RATE_LIMIT_REJECTED_COUNT.add(
        1.0,
        &[
            ("rate_limit.scope", scope.as_str()),
            ("rate_limit.granularity", granularity.as_str()),
        ],
    );
}

/// Counts a rate limit that could not be counted, its store not answering
/// (`ClientRateLimitCounter.recordUnavailable`).
pub fn count_rate_limit_unavailable() {
    RATE_LIMIT_UNAVAILABLE_COUNT.add(1.0, &[]);
}

/// Outcome of an enterprise license user-count sync run (`oneuptime.license.sync.count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LicenseSyncOutcome {
    Success,
    Error,
    DowngradeRefused,
    Empty,
}

impl LicenseSyncOutcome {
    /// The outcome label as Node's `ReportUserCount.ts` records it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Error => "error",
            Self::DowngradeRefused => "downgrade_refused",
            Self::Empty => "empty",
        }
    }
}

/// Counts one enterprise license sync / user-count report run (`oneuptime.license.sync.count`).
pub fn count_license_sync(outcome: LicenseSyncOutcome) {
    LICENSE_SYNC_COUNT.add(1.0, &[("outcome", outcome.as_str())]);
}

/// Outcome of processing a Stripe billing webhook event (`oneuptime.billing.webhook.count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingWebhookOutcome {
    Processed,
    Ignored,
    Error,
}

impl BillingWebhookOutcome {
    /// The outcome label as Node's `StripeBillingProvider.ts` records it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Processed => "processed",
            Self::Ignored => "ignored",
            Self::Error => "error",
        }
    }
}

/// Counts one billing provider webhook event (`oneuptime.billing.webhook.count`).
pub fn count_billing_webhook(event_type: &str, outcome: BillingWebhookOutcome) {
    let event_type = if event_type.trim().is_empty() {
        "unknown"
    } else {
        event_type.trim()
    };
    BILLING_WEBHOOK_COUNT.add(
        1.0,
        &[
            ("billing.event.type", event_type),
            ("outcome", outcome.as_str()),
        ],
    );
}

/// Counts one metered billing usage submission per product (`oneuptime.billing.metered_report.count`).
pub fn count_billing_metered_report(product: &str, success: bool) {
    let product = if product.trim().is_empty() {
        "unknown"
    } else {
        product.trim()
    };
    let outcome = if success { "success" } else { "error" };
    BILLING_METERED_REPORT_COUNT.add(1.0, &[("billing.product", product), ("outcome", outcome)]);
}

/// Counts the start of a daily metered usage report pass (`oneuptime.billing.metered_report.pass.count`).
pub fn count_billing_metered_report_pass_started() {
    BILLING_METERED_REPORT_PASS_COUNT.add(1.0, &[("event", "started")]);
}

/// Counts the completion of a daily metered usage report pass and records its total duration
/// in seconds (`oneuptime.billing.metered_report.pass.{count,duration}`).
pub fn record_billing_metered_report_pass_finished(duration_seconds: f64) {
    BILLING_METERED_REPORT_PASS_COUNT.add(1.0, &[("event", "finished")]);
    if duration_seconds.is_finite() {
        BILLING_METERED_REPORT_PASS_DURATION.record(duration_seconds.max(0.0), &[]);
    }
}

/// How long a run's `projects_left` stays this server's to report: a little over the hour between
/// runs, as the next run may be another server's (`PROJECTS_LEFT_REPORTED_FOR_MS`).
const METERED_PROJECTS_LEFT_TTL: std::time::Duration = std::time::Duration::from_secs(70 * 60);

/// Records how many projects remain in the current metered usage report pass on this server
/// (`oneuptime.billing.metered_report.pass.projects_left`), reported until a little after the next
/// run.
pub fn set_billing_metered_report_pass_projects_left(count: u64) {
    static LAST_PROJECTS_LEFT: std::sync::OnceLock<
        parking_lot::Mutex<Option<(u64, tokio::time::Instant)>>,
    > = std::sync::OnceLock::new();
    static REGISTERED: std::sync::Once = std::sync::Once::new();
    let state = LAST_PROJECTS_LEFT.get_or_init(|| parking_lot::Mutex::new(None));
    *state.lock() = Some((count, tokio::time::Instant::now()));
    REGISTERED.call_once(|| {
        BILLING_METERED_REPORT_PASS_PROJECTS_LEFT.observe(move || {
            let Some((left, measured_at)) = *state.lock() else {
                return Vec::new();
            };
            if measured_at.elapsed() > METERED_PROJECTS_LEFT_TTL {
                return Vec::new();
            }
            vec![(left as f64, Vec::new())]
        });
    });
}

/// Outcome of dispatching one cloud marketplace usage report (`oneuptime.marketplace.usage_report.count`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarketplaceUsageReportOutcome {
    Expired,
    Accepted,
    Retry,
    Failed,
}

impl MarketplaceUsageReportOutcome {
    /// The outcome label as Node's `MarketplaceUsageReporter.ts` records it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Expired => "expired",
            Self::Accepted => "accepted",
            Self::Retry => "retry",
            Self::Failed => "failed",
        }
    }
}

/// Counts one cloud marketplace usage report dispatch (`oneuptime.marketplace.usage_report.count`).
pub fn count_marketplace_usage_report(provider: &str, outcome: MarketplaceUsageReportOutcome) {
    let provider = if provider.trim().is_empty() {
        "unknown"
    } else {
        provider.trim()
    };
    MARKETPLACE_USAGE_REPORT_COUNT.add(
        1.0,
        &[
            ("marketplace.provider", provider),
            ("outcome", outcome.as_str()),
        ],
    );
}
