//! OneUptime Enterprise Edition (`ou-ee`) assembly module (`#13753`, `#13754`, `#13755`).
//!
//! Mirrors `ee/Server/Index.ts` (`ENTERPRISE_AREAS` 16-area load-bearing assembly order):
//! `License` -> `Identity` (SCIM) -> `TeamCompliance` -> `AuditLog` -> `LicenseServer`
//! -> `AdminHealth` -> `Workers` -> `WhiteLabel` -> `Marketplace` (self-hosted)
//! -> `AuditLogExport` -> `Backup` -> `CustomNotificationChannels` -> `SessionLength`
//! -> `HelpAndSupport` -> `Billing` -> `CloudMarketplace`.
//!
//! Startup fault isolation: `init()` iterates every area in order; a single area error NEVER
//! halts subsequent areas, and all errors are aggregated and returned.
//! Router hygiene: every mounted `/api` and `/identity` router applies auth/entitlement checks
//! strictly per-route (never a blanket `.layer(...)` intercepting core routes). The one layer
//! ou-ee installs, on its own routes only, is the caller layer (`caller`): it refuses nothing,
//! and gives each route the caller Node's middleware would, from the session or API key.
//!
//! [`server::OneUptimeEnterprise`] is the module the server takes
//! (`ou_app::enterprise::EnterpriseModule`), which `oneuptime-ee` hands it.

pub mod admin_health;
pub mod admin_health_clickhouse;
pub mod admin_query_console;
pub mod audit_export;
mod background_read;
pub mod backup_api;
pub mod backup_catalog;
pub mod backup_clickhouse;
pub mod backup_destination;
pub mod backup_engine;
pub mod backup_postgres;
pub mod backup_recorder;
pub mod backup_runner;
pub mod backup_scheduler;
pub mod backup_storage;
pub mod backup_store;
pub mod billing;
pub mod billing_hooks;
pub mod caller;
pub mod cloud_marketplace_adapters;
pub mod cloud_marketplace_apis;
pub mod cloud_marketplace_inbound;
pub mod cloud_marketplace_usage;
pub mod custom_channel_rules;
pub mod governance;
pub mod help_and_support;
pub mod instance_health;
pub mod license;
pub mod license_hooks;
pub mod marketplace;
pub mod marketplace_api;
pub mod marketplace_clients;
mod new_account;
pub mod pg_billing;
pub mod pg_governance;
pub mod pg_license;
pub mod pg_marketplace;
pub mod pg_scim;
pub mod plan_change_notices;
pub mod postgres_tools;
pub mod restore_drill;
pub mod restore_preview;
pub mod restore_runner;
pub mod scim;
mod scim_log;
mod scim_people;
mod scim_routes;
pub mod self_hosted_billing;
pub mod server;
pub mod session_length;
pub mod session_length_change;
mod stripe_api;
mod stripe_calls;
mod stripe_prepaid;
pub mod team_compliance;
pub mod vercel_marketplace_api;
pub mod vercel_marketplace_billing;
pub mod vercel_marketplace_monitors;
pub mod vercel_marketplace_provider;
pub mod vercel_marketplace_sign_in;
pub mod watched_table_billing;
pub mod workers;

use async_trait::async_trait;
pub use caller::EeAuth;
use std::fmt;
use std::sync::Arc;

/// Exact load-bearing 16-area Enterprise assembly order (`ee/Server/Index.ts`).
/// `License` MUST be first; `Billing` and `CloudMarketplace` MUST be last.
pub const ENTERPRISE_AREAS: &[&str] = &[
    "License",
    "Identity",
    "TeamCompliance",
    "AuditLog",
    "LicenseServer",
    "AdminHealth",
    "Workers",
    "WhiteLabel",
    "Marketplace",
    "AuditLogExport",
    "Backup",
    "CustomNotificationChannels",
    "SessionLength",
    "HelpAndSupport",
    "Billing",
    "CloudMarketplace",
];

/// Individual enterprise area lifecycle hook used by `EnterpriseAreaRunner`.
#[async_trait]
pub trait EnterpriseAreaHook: Send + Sync + fmt::Debug {
    /// Area name matching `ENTERPRISE_AREAS`.
    fn name(&self) -> &'static str;

    /// Initializes the area during startup.
    async fn init(&self) -> Result<(), String> {
        Ok(())
    }
}

/// Aggregated result of running fault-isolated startup across all areas.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FaultIsolatedReport {
    /// Names of areas executed in exact order.
    pub executed_areas: Vec<&'static str>,
    /// Collected `(area_name, error_message)` failures (never short-circuited).
    pub failures: Vec<(&'static str, String)>,
}

impl FaultIsolatedReport {
    /// Returns `true` iff zero areas failed.
    pub fn is_ok(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Fault-isolated runner executing `EnterpriseAreaHook`s in exact order.
#[derive(Debug, Default)]
pub struct EnterpriseAreaRunner {
    hooks: Vec<Arc<dyn EnterpriseAreaHook>>,
}

impl EnterpriseAreaRunner {
    /// Creates a runner with `hooks`.
    pub fn new(hooks: Vec<Arc<dyn EnterpriseAreaHook>>) -> Self {
        Self { hooks }
    }

    /// Calls `init()` on every hook in order; one failure NEVER stops subsequent hooks.
    pub async fn init_all(&self) -> FaultIsolatedReport {
        let mut report = FaultIsolatedReport::default();
        for hook in &self.hooks {
            report.executed_areas.push(hook.name());
            if let Err(err) = hook.init().await {
                report.failures.push((hook.name(), err));
            }
        }
        report
    }

    /// Puts `hook` in place of the area of its name.
    pub(crate) fn replace(&mut self, hook: Arc<dyn EnterpriseAreaHook>) {
        for slot in &mut self.hooks {
            if slot.name() == hook.name() {
                *slot = Arc::clone(&hook);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct FixedOutcomeHook {
        name: &'static str,
        outcome: Result<(), &'static str>,
    }

    #[async_trait]
    impl EnterpriseAreaHook for FixedOutcomeHook {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn init(&self) -> Result<(), String> {
            self.outcome.map_err(ToString::to_string)
        }
    }

    #[tokio::test]
    async fn init_all_collects_failures_without_stopping_later_areas() {
        let runner = EnterpriseAreaRunner::new(vec![
            Arc::new(FixedOutcomeHook {
                name: "billing",
                outcome: Err("stripe unavailable"),
            }),
            Arc::new(FixedOutcomeHook {
                name: "scim",
                outcome: Ok(()),
            }),
        ]);
        let report = runner.init_all().await;
        assert!(!report.is_ok());
        assert_eq!(report.executed_areas, vec!["billing", "scim"]);
        assert_eq!(
            report.failures,
            vec![("billing", "stripe unavailable".to_string())]
        );
    }
}
