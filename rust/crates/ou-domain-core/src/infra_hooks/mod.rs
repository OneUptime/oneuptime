//! The checks Node's services ran when an infrastructure table was written, as model hooks:
//! VMware health rules (`VMwareHealthSettingService`).
//!
//! [`register_infra_hooks`] registers them.

pub mod vmware_health;

use ou_db_pg::{HookRegistryError, PgHookRegistry};
use std::sync::Arc;

/// Registers the infrastructure tables' hooks.
pub fn register_infra_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register(
        "VMwareHealthSetting",
        Arc::new(vmware_health::VMwareHealthSettingHooks),
    )?;
    Ok(())
}
