//! The checks Node's services ran when an infrastructure table was written, as model hooks:
//! VMware health rules and their overrides (`VMwareHealthSettingService`,
//! `VMwareHealthRuleOverrideService`), Android log sessions (`HostLogSessionService`), and the
//! connection tests of the infrastructure kinds (`<Kind>ConnectionTestService`).
//!
//! [`register_infra_hooks`] registers them, with the server's Valkey to wake probes through
//! (`crate::probe_pending_work`).

pub mod android_redactor;
pub mod connection_tests;
pub mod host_log_sessions;
pub mod vmware_connection_tests;
pub mod vmware_health;
pub mod vmware_overrides;

use ou_cache::CacheBackend;
use ou_db_pg::{HookRegistryError, PgHookRegistry};
use std::sync::Arc;

/// Registers the infrastructure tables' hooks; `cache` is where probes are told work waits.
pub fn register_infra_hooks(
    registry: &mut PgHookRegistry,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Result<(), HookRegistryError> {
    registry.register(
        "VMwareHealthSetting",
        Arc::new(vmware_health::VMwareHealthSettingHooks),
    )?;
    registry.register(
        "VMwareHealthRuleOverride",
        Arc::new(vmware_overrides::VMwareHealthRuleOverrideHooks),
    )?;
    registry.register(
        "HostLogSession",
        Arc::new(host_log_sessions::HostLogSessionHooks),
    )?;
    registry.register(
        "VMwareVCenterConnectionTest",
        Arc::new(vmware_connection_tests::VMwareVCenterConnectionTestHooks::new(cache.clone())),
    )?;
    for kind in connection_tests::CONNECTION_TEST_KINDS {
        registry.register(
            kind.table,
            Arc::new(connection_tests::ConnectionTestHooks::new(
                *kind,
                cache.clone(),
            )),
        )?;
    }
    Ok(())
}
