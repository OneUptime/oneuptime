//! Core's billing facade (Node's `Common/Server/Services/BillingService.ts`):
//! every payment-provider call goes through it to the Enterprise module's
//! provider, and without one answers as a server without billing does.

use std::fmt;
use std::sync::Arc;

use crate::{BillingError, BillingProvider, MeteredPlanPrice, ProductType};

/// What the facade reads from the server's environment (Node's
/// `BillingConfig` and `WatchedTableStripePriceId`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BillingSettings {
    /// `BILLING_ENABLED` (Node's `IsBillingEnabled`).
    pub enabled: bool,
    /// Whether `BILLING_PRIVATE_KEY` is a test key (Node's
    /// `BillingService.isTestEnvironment`), which picks the test prices.
    pub test_environment: bool,
    /// `WATCHED_TABLE_STRIPE_PRICE_ID`, trimmed: the watched tables' price,
    /// which only the install names.
    pub watched_table_price_id: String,
}

impl BillingSettings {
    /// The settings of a server with `BILLING_ENABLED` read as `enabled`,
    /// `BILLING_PRIVATE_KEY` as `private_key` and
    /// `WATCHED_TABLE_STRIPE_PRICE_ID` as `watched_table_price_id`. The key is
    /// read for whether it is a test key, and not kept.
    pub fn new(enabled: bool, private_key: &str, watched_table_price_id: &str) -> Self {
        Self {
            enabled,
            test_environment: private_key.starts_with("sk_test"),
            watched_table_price_id: watched_table_price_id.trim().to_string(),
        }
    }
}

/// Core's billing facade (Node's `BillingService`).
#[derive(Clone)]
pub struct BillingService {
    settings: BillingSettings,
    provider: Option<Arc<dyn BillingProvider>>,
}

impl BillingService {
    /// The facade of a server with `settings`, handing calls to `provider`,
    /// the Enterprise module's (`EnterpriseModule::billing_provider`).
    pub fn new(settings: BillingSettings, provider: Option<Arc<dyn BillingProvider>>) -> Self {
        Self { settings, provider }
    }

    /// Whether billing is on (Node's `isBillingEnabled`), with or without a
    /// provider to bill through.
    pub fn is_billing_enabled(&self) -> bool {
        self.settings.enabled
    }

    /// The provider, when billing is on and the server has one (Node's
    /// `getProvider`): the calls that answer quietly without billing ask
    /// this.
    pub fn provider_if_enabled(&self) -> Option<&Arc<dyn BillingProvider>> {
        self.provider.as_ref().filter(|_| self.settings.enabled)
    }

    /// The provider, or [`BillingError::NotEnabled`] as a server without
    /// billing answers (Node's `getProviderOrThrow`).
    pub fn provider(&self) -> Result<&Arc<dyn BillingProvider>, BillingError> {
        self.provider_if_enabled().ok_or(BillingError::NotEnabled)
    }

    /// The price a metered product is charged at (Node's
    /// `getMeteredPlanPriceId`): the test or live price, and for watched
    /// tables only the one the install names (or, on a test key, the test
    /// one).
    pub fn metered_plan_price_id(&self, product_type: ProductType) -> Result<String, BillingError> {
        let test = self.settings.test_environment;
        let price = match product_type {
            ProductType::ActiveMonitoring if test => "price_1N6CHFANuQdJ93r7qDaLmb7S",
            ProductType::ActiveMonitoring => "price_1N6B9EANuQdJ93r7fj3bhcWP",
            ProductType::Logs if test => "price_1OPnB5ANuQdJ93r7jG4NLCJG",
            ProductType::Logs => "price_1OQ8gwANuQdJ93r74Pi85UQq",
            ProductType::Traces if test => "price_1OQ8i9ANuQdJ93r75J3wr0PX",
            ProductType::Traces => "price_1OQ8ivANuQdJ93r7NAR8KbH3",
            ProductType::Metrics if test => "price_1OQ8iqANuQdJ93r7wZ7gJ7Gb",
            ProductType::Metrics => "price_1OQ8j0ANuQdJ93r7WGzR0p6j",
            ProductType::Profiles if test => "price_1UlTZsANuQdJ93r7XlW5NWZd",
            ProductType::Profiles => "price_1UlTYIANuQdJ93r72wmKNWNQ",
            ProductType::SessionReplay if test => "price_1U0icaANuQdJ93r7yE4a6icc",
            ProductType::SessionReplay => "price_1U0iWJANuQdJ93r7iVAXwhdP",
            ProductType::SecurityEvents if test => "price_1U7efaANuQdJ93r74hFVOgdS",
            ProductType::SecurityEvents => "price_1U7edTANuQdJ93r7hR9jpBfv",
            ProductType::WatchedTables if !self.settings.watched_table_price_id.is_empty() => {
                &self.settings.watched_table_price_id
            }
            ProductType::WatchedTables if test => "price_1UY8imANuQdJ93r7P5GmOhds",
            ProductType::WatchedTables => {
                return Err(BillingError::BadData(format!(
                    "Plan with productType {} not found",
                    product_type.as_str()
                )))
            }
        };
        Ok(price.to_string())
    }

    /// Whether a metered product has a price (Node's `hasMeteredPlanPriceId`).
    pub fn has_metered_plan_price_id(&self, product_type: ProductType) -> bool {
        self.metered_plan_price_id(product_type).is_ok()
    }

    /// A metered product's plan, as the provider is handed one.
    pub fn metered_plan(&self, product_type: ProductType) -> MeteredPlanPrice {
        MeteredPlanPrice {
            product_type,
            price_id: self.metered_plan_price_id(product_type).ok(),
        }
    }
}

impl fmt::Debug for BillingService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BillingService")
            .field("settings", &self.settings)
            .field("provider", &self.provider)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Refusing;

    impl BillingService {
        /// Whether the server bills with a test key (Node's `isTestEnvironment`).
        fn is_test_environment(&self) -> bool {
            self.settings.test_environment
        }
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn settings_keep_whether_the_key_is_a_test_key_and_not_the_key() {
        let test_key = ["sk_", "test_", "abc"].concat();
        let settings = BillingSettings::new(true, &test_key, "  price_watched \n");
        assert_eq!(
            settings,
            BillingSettings {
                enabled: true,
                test_environment: true,
                watched_table_price_id: "price_watched".into(),
            }
        );
        assert!(!format!("{settings:?}").contains(&test_key));
        let live_key = ["sk_", "live_", "abc"].concat();
        assert!(!BillingSettings::new(false, &live_key, "").test_environment);
        assert_eq!(
            BillingSettings::default(),
            BillingSettings::new(false, "", "")
        );
    }

    #[tokio::test]
    async fn without_billing_or_a_provider_every_call_answers_not_enabled() -> TestResult {
        let provider: Arc<dyn BillingProvider> = Arc::new(Refusing);
        let enabled = BillingSettings {
            enabled: true,
            ..BillingSettings::default()
        };

        let billing = BillingService::new(enabled.clone(), Some(Arc::clone(&provider)));
        assert!(billing.is_billing_enabled());
        assert!(!billing.is_test_environment());
        assert_eq!(
            billing.provider()?.get_customer_balance("cus_1").await,
            Ok(5)
        );
        assert!(billing.provider_if_enabled().is_some());

        // The Community Edition, with BILLING_ENABLED: billing on, no provider.
        let community = BillingService::new(enabled, None);
        assert!(community.is_billing_enabled());
        assert!(community.provider_if_enabled().is_none());
        assert_eq!(community.provider().err(), Some(BillingError::NotEnabled));

        // The Enterprise Edition with billing off: a provider, never used.
        let off = BillingService::new(BillingSettings::default(), Some(provider));
        assert!(!off.is_billing_enabled());
        assert!(off.provider_if_enabled().is_none());
        assert_eq!(
            off.provider().err().map(|e| e.to_string()),
            Some("Billing is not enabled for this server.".to_string())
        );
        let printed = format!("{off:?}");
        assert!(printed.starts_with("BillingService { settings: BillingSettings {"));
        assert!(printed.contains("provider: Some(Refusing)"), "{printed}");
        Ok(())
    }

    #[test]
    fn metered_prices_are_nodes_test_and_live_prices() -> TestResult {
        let live = BillingService::new(BillingSettings::default(), None);
        let test = BillingService::new(
            BillingSettings {
                test_environment: true,
                ..BillingSettings::default()
            },
            None,
        );
        let prices = [
            (
                ProductType::ActiveMonitoring,
                "price_1N6CHFANuQdJ93r7qDaLmb7S",
                "price_1N6B9EANuQdJ93r7fj3bhcWP",
            ),
            (
                ProductType::Logs,
                "price_1OPnB5ANuQdJ93r7jG4NLCJG",
                "price_1OQ8gwANuQdJ93r74Pi85UQq",
            ),
            (
                ProductType::Traces,
                "price_1OQ8i9ANuQdJ93r75J3wr0PX",
                "price_1OQ8ivANuQdJ93r7NAR8KbH3",
            ),
            (
                ProductType::Metrics,
                "price_1OQ8iqANuQdJ93r7wZ7gJ7Gb",
                "price_1OQ8j0ANuQdJ93r7WGzR0p6j",
            ),
            (
                ProductType::Profiles,
                "price_1UlTZsANuQdJ93r7XlW5NWZd",
                "price_1UlTYIANuQdJ93r72wmKNWNQ",
            ),
            (
                ProductType::SessionReplay,
                "price_1U0icaANuQdJ93r7yE4a6icc",
                "price_1U0iWJANuQdJ93r7iVAXwhdP",
            ),
            (
                ProductType::SecurityEvents,
                "price_1U7efaANuQdJ93r74hFVOgdS",
                "price_1U7edTANuQdJ93r7hR9jpBfv",
            ),
        ];
        for (product, test_price, live_price) in prices {
            assert_eq!(test.metered_plan_price_id(product)?, test_price);
            assert_eq!(live.metered_plan_price_id(product)?, live_price);
            assert!(live.has_metered_plan_price_id(product));
            assert_eq!(
                live.metered_plan(product),
                MeteredPlanPrice {
                    product_type: product,
                    price_id: Some(live_price.to_string()),
                }
            );
        }

        // Watched tables: only the price the install names, or the test one.
        assert_eq!(
            test.metered_plan_price_id(ProductType::WatchedTables)?,
            "price_1UY8imANuQdJ93r7P5GmOhds"
        );
        assert_eq!(
            live.metered_plan_price_id(ProductType::WatchedTables),
            Err(BillingError::BadData(
                "Plan with productType Watched Tables not found".into()
            ))
        );
        assert!(!live.has_metered_plan_price_id(ProductType::WatchedTables));
        assert!(!live.metered_plan(ProductType::WatchedTables).has_price_id());
        let named = BillingService::new(
            BillingSettings::new(false, &["sk_", "test_x"].concat(), "price_named"),
            None,
        );
        assert_eq!(
            named.metered_plan_price_id(ProductType::WatchedTables)?,
            "price_named"
        );
        Ok(())
    }
}
