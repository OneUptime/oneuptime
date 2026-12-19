//! Data Observability's watched tables on the bill (Node's `WatchedTableMeteredPlan.reportCost`
//! at `9d77202ce4e`): what the daily count of a project's watched tables costs this month, told
//! to the payment provider on the project's metered subscription.
//!
//! The count is the community server's (`DataObservability:CountWatchedTables`,
//! `ou_domain_platform::data_observability::store_scanner`); a server with billing hands it this
//! report, so the count is kept on the project once its cost went through. The month's cost goes
//! in cents - the price is one cent a unit - so the install's rates stay the only copy of what a
//! table costs. A project with no subscription, or one that may not be charged now, is not told
//! of; a cost that falls to nothing is told only where the subscription carries the price.

use crate::pg_billing::{
    billing_settings_from_env, subscription_plans_from_env, PgBillingStore, PgMeteredPaymentCheck,
    PgPayAsYouGoService,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_billing::{BillingProvider, BillingService, MeteredUsageWriteOptions, ProductType};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_domain_platform::data_observability::store_scanner::{
    DataStoreScannerExecutor, WatchedTableCostReport,
};
use ou_domain_platform::data_observability::watched_tables::{
    watched_tables_cost_in_cents, WatchedTableBilling, WatchedTablePricing,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor};
use ou_workers::executors::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// The daily count's job, which this server runs with the report.
pub const COUNT_WATCHED_TABLES_JOB: &str = "DataObservability:CountWatchedTables";

/// What a report with no payment provider to tell says.
pub const NO_PAYMENT_PROVIDER: &str =
    "billing is on, but this server has no payment provider to report the watched tables' cost to";

/// The watched tables' cost, told to Stripe (`WatchedTableMeteredPlan.reportCost`).
#[derive(Debug)]
pub struct WatchedTableCosts {
    pool: PgPool,
    billing: BillingService,
    payg: PgPayAsYouGoService,
    pricing: WatchedTablePricing,
}

impl WatchedTableCosts {
    /// The report, through `billing`'s provider, deciding who may be charged with `payg`.
    pub fn new(
        pool: PgPool,
        billing: BillingService,
        payg: PgPayAsYouGoService,
        pricing: WatchedTablePricing,
    ) -> Self {
        Self {
            pool,
            billing,
            payg,
            pricing,
        }
    }
}

fn text(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[async_trait]
impl WatchedTableCostReport for WatchedTableCosts {
    async fn report(&self, project_id: Uuid, count: i64, reported: i64) -> Result<(), String> {
        let Some(provider) = self.billing.provider_if_enabled() else {
            return Err(NO_PAYMENT_PROVIDER.to_string());
        };
        let provider: &dyn BillingProvider = provider.as_ref();
        let project: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "paymentProviderMeteredSubscriptionId", "paymentProviderPlanId"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(text)?;
        // No subscription to meter, or no plan: nothing to tell.
        let Some((Some(subscription), Some(plan))) = project else {
            return Ok(());
        };
        if subscription.is_empty() || plan.is_empty() {
            return Ok(());
        }
        let price = self.billing.metered_plan(ProductType::WatchedTables);
        let now = Utc::now();
        let check = PgMeteredPaymentCheck::new(&self.payg, provider, now);
        let cost = watched_tables_cost_in_cents(count as f64, &self.pricing);
        if cost <= 0 {
            // Nothing to charge now, and nothing charged before: nothing to tell.
            if watched_tables_cost_in_cents(reported as f64, &self.pricing) <= 0 {
                return Ok(());
            }
            // The cost fell to nothing: told where the subscription carries the price, so the
            // month is not billed at what was reported last.
            let items = provider
                .get_subscription_items(&subscription)
                .await
                .map_err(text)?;
            if items.iter().any(|item| item.price_id == price.price_id()) {
                provider
                    .add_or_update_metered_pricing(
                        &subscription,
                        &price,
                        0,
                        MeteredUsageWriteOptions::new(&check),
                    )
                    .await
                    .map_err(text)?;
            }
            return Ok(());
        }
        // A cost is charged only to a project that may be charged now.
        let Some(authorization) = self
            .payg
            .authorize_usage_now(project_id, true, Some(provider), now)
            .await?
        else {
            return Ok(());
        };
        let mut options = MeteredUsageWriteOptions::new(&check);
        options.live_authorization = Some(&authorization);
        provider
            .add_or_update_metered_pricing(
                &subscription,
                &price,
                u64::try_from(cost).unwrap_or(0),
                options,
            )
            .await
            .map_err(text)
    }
}

/// Runs the daily count of the watched tables with their cost told to the payment provider, on a
/// server with billing: the community server's count, handed [`WatchedTableCosts`].
pub fn register_watched_table_count(
    executors: &mut DomainExecutorRegistry,
    deps: &ExecutorDeps,
    env: &EnvSource,
    provider: Option<Arc<dyn BillingProvider>>,
    cache: Option<Arc<dyn CacheBackend>>,
) {
    let settings = billing_settings_from_env(env);
    let billing = BillingService::new(settings.clone(), provider);
    let mut warnings = Vec::new();
    let pricing = WatchedTablePricing::from_env(env, &mut warnings);
    let watched_tables = WatchedTableBilling {
        billing_enabled: settings.enabled,
        has_price: billing.has_metered_plan_price_id(ProductType::WatchedTables),
        pricing,
        pays_as_it_goes: None,
    };
    let payg = PgPayAsYouGoService::new(
        Arc::new(PgBillingStore::new(deps.pool.clone())),
        cache,
        subscription_plans_from_env(env),
    );
    let report = WatchedTableCosts::new(deps.pool.clone(), billing, payg, pricing);
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(
        DataStoreScannerExecutor::with_watched_table_billing(deps.clone(), watched_tables)
            .with_cost_report(Arc::new(report)),
    );
    executors.register_job(COUNT_WATCHED_TABLES_JOB, executor);
}
