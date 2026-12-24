//! The checks Node's services ran when an infrastructure table was written, as model hooks:
//! VMware health rules and their overrides (`VMwareHealthSettingService`,
//! `VMwareHealthRuleOverrideService`), Android log sessions (`HostLogSessionService`), the
//! connections a probe collects - a vCenter's (`VMwareVCenterConnection`), a storage array's
//! (`StorageArrayConnectionRules`), an XCP-ng pool's (`XcpNgConnectionRules`), an OpenStack
//! cloud's (`OpenStackCloudConnection`) with its checks (`OpenStackCloudCheckService`), a host's
//! (`HostCollectionRules`) with its credential profiles (`HostCredentialProfileService`), on what
//! they share (`connection_rules`) - and their connection tests (`<Kind>ConnectionTestService`).
//!
//! [`register_infra_hooks`] registers them, with the server's Valkey to wake probes through
//! (`crate::probe_pending_work`).

pub mod android_redactor;
mod connection_rules;
pub mod host_collection;
pub mod host_connection_tests;
pub mod host_credential_profiles;
pub mod host_log_sessions;
#[cfg(test)]
mod kept_spellings_tests;
pub mod openstack_checks;
pub mod openstack_clouds;
pub mod openstack_connection_tests;
mod openstack_settings;
pub mod storage_arrays;
pub mod vcenter_connections;
pub mod vmware_connection_tests;
pub mod vmware_health;
pub mod vmware_overrides;
pub mod xcp_ng_connection_tests;
pub mod xcp_ng_connections;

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
    // The OpenStack parts a maintenance event is on, kept as Node kept them, and who is told of
    // it, and of an incident on such a part.
    crate::openstack_notice_writer::register_notice_hooks(registry)?;
    registry.register(
        "VMwareHealthRuleOverride",
        Arc::new(vmware_overrides::VMwareHealthRuleOverrideHooks),
    )?;
    registry.register(
        "HostLogSession",
        Arc::new(host_log_sessions::HostLogSessionHooks),
    )?;
    registry.register(
        "VMwareVCenter",
        Arc::new(vcenter_connections::VCenterConnectionHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "VMwareVCenterConnectionTest",
        Arc::new(vmware_connection_tests::VMwareVCenterConnectionTestHooks::new(cache.clone())),
    )?;
    registry.register(
        "StorageArrayConnection",
        Arc::new(storage_arrays::StorageArrayConnectionHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "StorageArrayConnectionTest",
        Arc::new(storage_arrays::StorageArrayConnectionTestHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "XcpNgConnection",
        Arc::new(xcp_ng_connections::XcpNgConnectionHooks::new(cache.clone())),
    )?;
    registry.register(
        "XcpNgConnectionTest",
        Arc::new(xcp_ng_connection_tests::XcpNgConnectionTestHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "OpenStackCloud",
        Arc::new(openstack_clouds::OpenStackCloudHooks::new(cache.clone())),
    )?;
    registry.register(
        "OpenStackCloudConnectionTest",
        Arc::new(openstack_connection_tests::OpenStackCloudConnectionTestHooks::new(cache.clone())),
    )?;
    registry.register(
        "OpenStackCloudCheck",
        Arc::new(openstack_checks::OpenStackCloudCheckHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "Host",
        Arc::new(host_collection::HostHooks::new(cache.clone())),
    )?;
    registry.register(
        "HostCredentialProfile",
        Arc::new(host_credential_profiles::HostCredentialProfileHooks::new(
            cache.clone(),
        )),
    )?;
    registry.register(
        "HostConnectionTest",
        Arc::new(host_connection_tests::HostConnectionTestHooks::new(cache)),
    )?;
    Ok(())
}
