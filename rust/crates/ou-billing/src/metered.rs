//! What a metered usage write is handed (Node's `MeteredUsageWriteOptions`,
//! `BillingProviderMeteredPlan`, `MeteredPlanReportOptions`,
//! `MeteredReportAuthorization` and `LiveUsageAuthorization`, in
//! `Common/Server/Types/Billing/`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::fmt;
use std::future::Future;
use std::pin::Pin;

use crate::BillingError;

/// The products a metered plan bills (Node's `ProductType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProductType {
    /// `Logs`.
    Logs,
    /// `Traces`.
    Traces,
    /// `Metrics`.
    Metrics,
    /// `Profiles`.
    Profiles,
    /// `Session Replay`.
    SessionReplay,
    /// `Security Events`.
    SecurityEvents,
    /// `Active Monitoring`.
    ActiveMonitoring,
    /// `Watched Tables`: Data Observability's watched tables, charged only
    /// once the install names their price.
    WatchedTables,
}

impl ProductType {
    /// Every product, in Node's order.
    pub const ALL: [ProductType; 8] = [
        ProductType::Logs,
        ProductType::Traces,
        ProductType::Metrics,
        ProductType::Profiles,
        ProductType::SessionReplay,
        ProductType::SecurityEvents,
        ProductType::ActiveMonitoring,
        ProductType::WatchedTables,
    ];

    /// Node's word for it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Traces => "Traces",
            Self::Metrics => "Metrics",
            Self::Profiles => "Profiles",
            Self::SessionReplay => "Session Replay",
            Self::SecurityEvents => "Security Events",
            Self::ActiveMonitoring => "Active Monitoring",
            Self::WatchedTables => "Watched Tables",
        }
    }

    /// Parses Node's stored `TelemetryUsageBilling.productType` string.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "Logs" => Some(Self::Logs),
            "Traces" => Some(Self::Traces),
            "Metrics" => Some(Self::Metrics),
            "Profiles" => Some(Self::Profiles),
            "Session Replay" => Some(Self::SessionReplay),
            "Security Events" => Some(Self::SecurityEvents),
            "Active Monitoring" => Some(Self::ActiveMonitoring),
            "Watched Tables" => Some(Self::WatchedTables),
            _ => None,
        }
    }
}

/// A metered plan, as the payment provider is handed one (Node's
/// `BillingProviderMeteredPlan`): what it meters, and its price at the
/// provider when the install has one (`BillingService.getMeteredPlanPriceId`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeteredPlanPrice {
    /// What the plan meters.
    pub product_type: ProductType,
    /// Its price at the provider (`price_...`), or `None` without one.
    pub price_id: Option<String>,
}

impl MeteredPlanPrice {
    /// Whether the plan has a price to charge (Node's `hasPriceId`).
    pub fn has_price_id(&self) -> bool {
        !self.price_id().is_empty()
    }

    /// Its price (Node's `getPriceId`), empty without one.
    pub fn price_id(&self) -> &str {
        self.price_id.as_deref().unwrap_or_default()
    }
}

/// Proof that a project's payment setup was read live a moment ago (Node's
/// `LiveUsageAuthorization`). Only the pay-as-you-go check mints one: its
/// fields are this crate's, so no other crate can make one. It is honoured
/// only for the project it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveUsageAuthorization {
    pub(crate) project_id: String,
    pub(crate) decided_at_ms: i64,
}

impl LiveUsageAuthorization {
    /// Mints a live authorization token after a fresh live check of `project_id`.
    pub fn new(project_id: impl Into<String>, decided_at_ms: i64) -> Self {
        Self {
            project_id: project_id.into(),
            decided_at_ms,
        }
    }

    /// The project it was decided for.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// When it was decided, in milliseconds since the epoch.
    pub fn decided_at_ms(&self) -> i64 {
        self.decided_at_ms
    }
}

/// The daily usage report's live check of a project's payment setup, made
/// once for all of the project's plans (Node's `MeteredReportAuthorization`).
/// Only the pay-as-you-go check makes one (`authorizeMeteredReport`): its
/// fields are this crate's. A plan handed one acts on it for the project it
/// names instead of checking again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeteredReportAuthorization {
    pub(crate) project_id: String,
    pub(crate) decided_at_ms: i64,
    pub(crate) live_authorization: Option<LiveUsageAuthorization>,
    pub(crate) telemetry_billing_starts_at: Option<DateTime<Utc>>,
    pub(crate) telemetry_billing_start_error: Option<BillingError>,
}

impl MeteredReportAuthorization {
    /// The project it was decided for: it answers for no other.
    pub fn project_id(&self) -> &str {
        &self.project_id
    }

    /// When it was decided, in milliseconds since the epoch.
    pub fn decided_at_ms(&self) -> i64 {
        self.decided_at_ms
    }
}

/// What a metered plan's report is handed (Node's `MeteredPlanReportOptions`).
#[derive(Clone, Copy, Default)]
pub struct MeteredPlanReportOptions<'a> {
    /// The metered subscription to report to, when it is not the project's
    /// yet: the one a new subscription has just made.
    pub metered_plan_subscription_id: Option<&'a str>,
    /// Work done before each write.
    pub before_usage_write: Option<&'a BeforeUsageWrite>,
    /// The daily report's check, made once for all of the project's plans.
    pub authorization: Option<&'a MeteredReportAuthorization>,
}

impl fmt::Debug for MeteredPlanReportOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MeteredPlanReportOptions")
            .field(
                "metered_plan_subscription_id",
                &self.metered_plan_subscription_id,
            )
            .field("has_before_usage_write", &self.before_usage_write.is_some())
            .field("authorization", &self.authorization)
            .finish()
    }
}

/// A product billed by use, as the payment provider is handed one (Node's
/// `BillingProviderMeteredPlan`, which `ServerMeteredPlan` implements): its
/// price, and the report of what a project used.
#[async_trait]
pub trait ServerMeteredPlan: Send + Sync + fmt::Debug {
    /// What it meters and its price at the provider, when the install has
    /// one (`getProductType`, `getPriceId`, `hasPriceId`).
    fn price(&self) -> MeteredPlanPrice;

    /// Tells the payment provider what the project used
    /// (`reportQuantityToBillingProvider`).
    async fn report_quantity_to_billing_provider(
        &self,
        project_id: &str,
        options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError>;
}

/// What [`BeforeUsageWrite`] hands back to wait on.
pub type UsageWriteFuture = Pin<Box<dyn Future<Output = Result<(), BillingError>> + Send>>;

/// Work done just before each write that charges usage (Node's
/// `BeforeUsageWrite`): the metered report pass records what it is about to
/// charge, and its error stops the write.
pub type BeforeUsageWrite = dyn Fn() -> UsageWriteFuture + Send + Sync;

/// The check a usage write makes before it charges a subscription (Node's
/// `PayAsYouGoBillingService.requireMeteredSubscriptionPayment`, which the
/// Stripe provider calls with the subscription it read).
#[async_trait]
pub trait MeteredPaymentCheck: Send + Sync {
    /// `Ok` when the project whose payment provider customer is
    /// `customer_id` may be charged for usage: a live authorization for that
    /// project, or a check of its payment setup now. Otherwise Node's
    /// `PaymentRequiredException`.
    async fn require_metered_subscription_payment(
        &self,
        customer_id: &str,
        live_authorization: Option<&LiveUsageAuthorization>,
    ) -> Result<(), BillingError>;
}

/// What a usage write is handed (Node's `MeteredUsageWriteOptions`), with the
/// payment check the write makes before it charges.
#[derive(Clone, Copy)]
pub struct MeteredUsageWriteOptions<'a> {
    /// The check made before usage is charged.
    pub payment_check: &'a dyn MeteredPaymentCheck,
    /// The live authorization the reporting plan made a moment ago.
    pub live_authorization: Option<&'a LiveUsageAuthorization>,
    /// Work done before each write.
    pub before_usage_write: Option<&'a BeforeUsageWrite>,
    /// The usage record's idempotency key at the provider: the id of the
    /// report whose usage rows it charges.
    pub idempotency_key: Option<&'a str>,
}

impl<'a> MeteredUsageWriteOptions<'a> {
    /// Options with `payment_check` and nothing else.
    pub fn new(payment_check: &'a dyn MeteredPaymentCheck) -> Self {
        Self {
            payment_check,
            live_authorization: None,
            before_usage_write: None,
            idempotency_key: None,
        }
    }

    /// Does the work to do before a write, when there is some.
    pub async fn before_usage_write(&self) -> Result<(), BillingError> {
        match self.before_usage_write {
            Some(before) => before().await,
            None => Ok(()),
        }
    }
}

impl fmt::Debug for MeteredUsageWriteOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MeteredUsageWriteOptions")
            .field("live_authorization", &self.live_authorization)
            .field("has_before_usage_write", &self.before_usage_write.is_some())
            .field("idempotency_key", &self.idempotency_key)
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    impl MeteredReportAuthorization {
        /// The live check's token; `None` when the project may not incur usage
        /// charges.
        fn live_authorization(&self) -> Option<&LiveUsageAuthorization> {
            self.live_authorization.as_ref()
        }

        /// The first day the project's telemetry is billed for, when known.
        fn telemetry_billing_starts_at(&self) -> Option<DateTime<Utc>> {
            self.telemetry_billing_starts_at
        }

        /// Why that day could not be read, which the telemetry plans fail with.
        fn telemetry_billing_start_error(&self) -> Option<&BillingError> {
            self.telemetry_billing_start_error.as_ref()
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn products_are_named_as_node_names_them() {
        let names: Vec<&str> = ProductType::ALL.iter().map(|p| p.as_str()).collect();
        assert_eq!(
            names,
            [
                "Logs",
                "Traces",
                "Metrics",
                "Profiles",
                "Session Replay",
                "Security Events",
                "Active Monitoring",
                "Watched Tables",
            ]
        );
    }

    #[test]
    fn a_plan_without_a_price_charges_nothing() {
        let priced = MeteredPlanPrice {
            product_type: ProductType::Logs,
            price_id: Some("price_logs".into()),
        };
        assert!(priced.has_price_id());
        assert_eq!(priced.price_id(), "price_logs");
        for price_id in [None, Some(String::new())] {
            let unpriced = MeteredPlanPrice {
                product_type: ProductType::WatchedTables,
                price_id,
            };
            assert!(!unpriced.has_price_id());
            assert_eq!(unpriced.price_id(), "");
        }
    }

    #[test]
    fn a_report_authorization_says_what_was_decided_and_for_whom() {
        let live = LiveUsageAuthorization {
            project_id: "project-1".into(),
            decided_at_ms: 5,
        };
        let starts = DateTime::from_timestamp(1_700_000_000, 0);
        let authorization = MeteredReportAuthorization {
            project_id: "project-1".into(),
            decided_at_ms: 5,
            live_authorization: Some(live.clone()),
            telemetry_billing_starts_at: starts,
            telemetry_billing_start_error: Some(BillingError::Api("down".into())),
        };
        assert_eq!(authorization.project_id(), "project-1");
        assert_eq!(authorization.decided_at_ms(), 5);
        assert_eq!(authorization.live_authorization(), Some(&live));
        assert_eq!(authorization.telemetry_billing_starts_at(), starts);
        assert_eq!(
            authorization.telemetry_billing_start_error(),
            Some(&BillingError::Api("down".into()))
        );
        let options = MeteredPlanReportOptions {
            metered_plan_subscription_id: Some("sub_m"),
            authorization: Some(&authorization),
            ..MeteredPlanReportOptions::default()
        };
        let printed = format!("{options:?}");
        assert!(
            printed.starts_with(
                "MeteredPlanReportOptions { metered_plan_subscription_id: Some(\"sub_m\"), has_before_usage_write: false, authorization: Some("
            ),
            "{printed}"
        );
    }

    /// A plan whose report says which subscription it was handed.
    #[derive(Debug)]
    struct Reporting;

    #[async_trait]
    impl ServerMeteredPlan for Reporting {
        fn price(&self) -> MeteredPlanPrice {
            MeteredPlanPrice {
                product_type: ProductType::ActiveMonitoring,
                price_id: Some("price_monitors".into()),
            }
        }

        async fn report_quantity_to_billing_provider(
            &self,
            project_id: &str,
            options: MeteredPlanReportOptions<'_>,
        ) -> Result<(), BillingError> {
            Err(BillingError::BadData(format!(
                "{project_id} {}",
                options.metered_plan_subscription_id.unwrap_or_default()
            )))
        }
    }

    #[tokio::test]
    async fn a_plan_is_reported_through_the_contract() {
        let plan: Arc<dyn ServerMeteredPlan> = Arc::new(Reporting);
        assert_eq!(plan.price().product_type, ProductType::ActiveMonitoring);
        let options = MeteredPlanReportOptions {
            metered_plan_subscription_id: Some("sub_m"),
            ..MeteredPlanReportOptions::default()
        };
        assert_eq!(
            plan.report_quantity_to_billing_provider("project-1", options)
                .await,
            Err(BillingError::BadData("project-1 sub_m".into()))
        );
        assert_eq!(format!("{plan:?}"), "Reporting");
    }

    #[derive(Debug)]
    struct Allowing;

    #[async_trait]
    impl MeteredPaymentCheck for Allowing {
        async fn require_metered_subscription_payment(
            &self,
            customer_id: &str,
            live_authorization: Option<&LiveUsageAuthorization>,
        ) -> Result<(), BillingError> {
            match live_authorization {
                Some(authorization) if authorization.project_id() == customer_id => Ok(()),
                _ => Err(BillingError::PaymentRequired(customer_id.to_string())),
            }
        }
    }

    #[tokio::test]
    async fn options_run_the_work_before_a_write_and_print_no_callback() -> TestResult {
        let check = Allowing;
        let bare = MeteredUsageWriteOptions::new(&check);
        assert_eq!(bare.before_usage_write().await, Ok(()));
        assert_eq!(
            format!("{bare:?}"),
            "MeteredUsageWriteOptions { live_authorization: None, has_before_usage_write: false, idempotency_key: None, .. }"
        );

        let authorization = LiveUsageAuthorization {
            project_id: "cus_1".into(),
            decided_at_ms: 7,
        };
        assert_eq!(authorization.decided_at_ms(), 7);
        let runs = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&runs);
        let before: Box<BeforeUsageWrite> = Box::new(move || {
            let runs = Arc::clone(&counted);
            Box::pin(async move {
                match runs.fetch_add(1, Ordering::SeqCst) {
                    0 => Ok(()),
                    _ => Err(BillingError::BadData("recorded already".into())),
                }
            })
        });
        let options = MeteredUsageWriteOptions {
            live_authorization: Some(&authorization),
            before_usage_write: Some(before.as_ref()),
            idempotency_key: Some("report-1"),
            ..bare
        };
        assert_eq!(options.before_usage_write().await, Ok(()));
        assert_eq!(
            options.before_usage_write().await,
            Err(BillingError::BadData("recorded already".into()))
        );
        assert_eq!(runs.load(Ordering::SeqCst), 2);
        let printed = format!("{options:?}");
        assert!(
            printed.contains("has_before_usage_write: true"),
            "{printed}"
        );
        assert!(printed.contains("Some(\"report-1\")"), "{printed}");

        let copied = options;
        assert_eq!(
            copied
                .payment_check
                .require_metered_subscription_payment("cus_1", copied.live_authorization)
                .await,
            Ok(())
        );
        assert_eq!(
            check
                .require_metered_subscription_payment("cus_2", None)
                .await,
            Err(BillingError::PaymentRequired("cus_2".into()))
        );

        let minted = LiveUsageAuthorization::new("proj-9", 12345);
        assert_eq!(minted.project_id(), "proj-9");
        assert_eq!(minted.decided_at_ms(), 12345);

        for (raw, expected) in [
            ("Logs", Some(ProductType::Logs)),
            (" Traces ", Some(ProductType::Traces)),
            ("Metrics", Some(ProductType::Metrics)),
            ("Profiles", Some(ProductType::Profiles)),
            ("Session Replay", Some(ProductType::SessionReplay)),
            ("Security Events", Some(ProductType::SecurityEvents)),
            ("Active Monitoring", Some(ProductType::ActiveMonitoring)),
            ("Watched Tables", Some(ProductType::WatchedTables)),
            ("Unknown", None),
        ] {
            assert_eq!(ProductType::parse(raw), expected, "{raw}");
        }
        Ok(())
    }
}
