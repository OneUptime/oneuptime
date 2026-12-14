//! The hooks of the models no domain crate owns (`ou-model-hooks`): what Node's
//! `DatabaseService` subclasses for them override, run by `PgService` where Node runs it.
//!
//! [`register_model_hooks`] registers every one of them; the server calls it, as it calls
//! each crate's, into the one `PgHookRegistry` it hands every `PgService`. It also registers
//! the hooks of Node's generic base classes under the tables of the services that extend them
//! (`PgHookRegistry::register_base`), so they run beneath whatever hooks each table's own
//! crate registers.
//!
//! What every crate's hooks may use beside the service, the app's pool, its Valkey, where its
//! dashboard is and where access changes are announced, is a [`ModelHookDeps`] the app builds
//! once and hands to each crate's `register_model_hooks`.

pub mod alert_episode_feed;
pub mod alert_feed;
pub mod archivable_value_guard;
pub mod archivable_values;
pub mod budgets;
pub mod deps;
pub mod feed;
pub mod incident_episode_feed;
pub mod incident_feed;
pub mod js;
pub mod label_and_owner_rules;
pub mod line_items;
pub mod off_hours;
pub mod owner_picks;
pub mod recommendation;
pub mod required_tags;
pub mod service_references;
pub mod settings;
pub mod state_order;
pub mod state_order_guard;
pub mod views;

pub use deps::{DashboardUrl, HookCache, ModelHookDeps};
use ou_db_pg::{HookRegistryError, ModelHooks, PgHookRegistry};
use std::sync::Arc;

/// The tables whose hooks this crate holds, each with them.
fn model_hooks() -> [(&'static str, Arc<dyn ModelHooks>); 7] {
    [
        (
            "CloudCostLineItem",
            Arc::new(line_items::CloudCostLineItemHooks),
        ),
        (
            "CloudCostSetting",
            Arc::new(settings::CloudCostSettingHooks),
        ),
        ("CloudCostView", Arc::new(views::CloudCostViewHooks)),
        (
            "CloudOffHoursSchedule",
            Arc::new(off_hours::CloudOffHoursScheduleHooks),
        ),
        (
            "CloudRequiredTag",
            Arc::new(required_tags::CloudRequiredTagHooks),
        ),
        ("OpenStackBudget", Arc::new(budgets::OpenStackBudgetHooks)),
        (
            "RecommendationDismissal",
            Arc::new(recommendation::RecommendationDismissalHooks),
        ),
    ]
}

/// Registers the hooks of every model this crate owns into `registry`, and those of Node's
/// generic base classes under the tables of their subclasses. None of them uses `_deps` yet.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    _deps: &ModelHookDeps,
) -> Result<(), HookRegistryError> {
    for (table, hooks) in model_hooks() {
        registry.register(table, hooks)?;
    }
    label_and_owner_rules::register_label_and_owner_rule_hooks(registry)?;
    service_references::register_service_reference_hooks(registry)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hook_registers_once() -> Result<(), HookRegistryError> {
        let mut registry = PgHookRegistry::new();
        register_model_hooks(&mut registry, &ModelHookDeps::default())?;
        let mut tables = vec![
            "CloudCostLineItem",
            "CloudCostSetting",
            "CloudCostView",
            "CloudOffHoursSchedule",
            "CloudRequiredTag",
            "OpenStackBudget",
            "RecommendationDismissal",
        ];
        tables.extend(label_and_owner_rules::LABEL_AND_OWNER_RULE_TABLES);
        tables.extend(
            service_references::TAKEOVERS
                .iter()
                .map(|takeover| takeover.table),
        );
        tables.sort_unstable();
        assert_eq!(registry.table_names(), tables);
        assert_eq!(
            register_model_hooks(&mut registry, &ModelHookDeps::default()),
            Err(HookRegistryError::AlreadyRegistered("CloudCostLineItem"))
        );
        Ok(())
    }
}
