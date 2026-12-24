//! The background jobs of the infrastructure, virtualization, network, cloud and device
//! management inventories, and of packet captures, as Node's Workers feature set runs them
//! (`App/FeatureSet/Workers/Jobs/...`). Each is an executor of the `ou-workers` catalog job
//! of Node's name, reading and writing through the worker's stores ([`ExecutorDeps`]). The
//! server puts them on its executors with [`register_executors`].
//!
//! - [`alert_policies`]: network alert policies' monitors converged every five minutes
//!   (`NetworkAlertPolicy:ReconcilePolicies`).
//! - [`auto_import`]: discovered hosts imported by the project's auto import rules every
//!   minute (`NetworkDeviceDiscovery:ProcessAutoImportRules`).
//! - [`connection_tests`]: the connection tests no probe will answer, failed every minute
//!   (`<Kind>:ExpireConnectionTests`).
//! - [`discovered_device_age_out`]: the discovered devices nothing sees any more, removed
//!   hourly (`NetworkDeviceDiscovery:AgeOutDiscoveredDevices`).
//! - [`discovered_inventory`]: what the Discovered Devices list knows of a monitored device -
//!   its maker, what its controller calls it - copied onto it hourly
//!   (`NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory`).
//! - [`discovery_imports`]: a project's imports of discovered hosts run as a job, and every
//!   minute the stalled ones picked up again or failed
//!   (`NetworkDeviceDiscovery:RunDiscoveryImports`, `NetworkDeviceDiscovery:SweepDiscoveryImports`).
//! - [`discovery_scans`]: subnet discovery scans kept honest every minute: silent ones failed,
//!   due recurring ones queued again, unclaimed ones explained
//!   (`NetworkDeviceDiscovery:RequeueRecurringScans`).
//! - [`inventory_items`]: network devices, cloud resources, functions, apps, IoT devices and
//!   container hosts, copied to their items in the asset inventory every fifteen minutes
//!   (`TelemetryEntity:SyncInventoryEntities`).
//! - [`packet_capture`]: the two clocks of a packet capture, `PacketCapture:FailStaleCaptures`
//!   and `PacketCapture:DeleteExpiredCaptures`.
//! - [`site_rollups`]: network sites' health rolled up, a project's due sites at a time
//!   (`NetworkSite:RecomputeDueRollups`) and every five minutes the stale ones
//!   (`NetworkSite:RecomputeStaleRollups`).

pub mod alert_policies;
pub mod auto_import;
pub mod connection_reads;
pub mod connection_tests;
pub mod controller_device_add;
pub mod discovered_device_age_out;
pub mod discovered_inventory;
pub mod discovery_imports;
pub mod discovery_scans;
pub mod inventory_items;
pub mod openstack;
pub mod openstack_budgets;
pub mod openstack_capacity;
pub mod openstack_notices_send;
pub mod openstack_usage;
pub mod packet_capture;
pub mod site_rollups;
pub mod xcp_ng_token_expiry;

use ou_notifications::email_templates::{replace_product_name, ONEUPTIME_PRODUCT_NAME};
use ou_notifications::handlebars::is_js_space;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::{BrandingSource, ExecutorDeps};

/// Puts the jobs of this module on the worker's executors, reading and writing through
/// `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    alert_policies::register_executors(registry, deps);
    auto_import::register_executors(registry, deps);
    connection_reads::register_executors(registry, deps);
    connection_tests::register_executors(registry, deps);
    controller_device_add::register_executors(registry, deps);
    discovered_device_age_out::register_executors(registry, deps);
    discovered_inventory::register_executors(registry, deps);
    discovery_imports::register_executors(registry, deps);
    discovery_scans::register_executors(registry, deps);
    inventory_items::register_executors(registry, deps);
    openstack::register_executors(registry, deps);
    packet_capture::register_executors(registry, deps);
    site_rollups::register_executors(registry, deps);
    xcp_ng_token_expiry::register_executors(registry, deps);
}

/// `text` in the installation's own name (`ProductBrandingText.brandText`): each "OneUptime"
/// that names the product written as the name the installation set, trimmed. Text stays as it
/// is for an installation that set no name, a blank one, or "OneUptime" itself.
pub async fn brand_text(text: &str, branding: &dyn BrandingSource) -> String {
    let product_name = branding.product_name().await;
    match product_name
        .as_deref()
        .map(|name| name.trim_matches(is_js_space))
    {
        Some(name) if !name.is_empty() && name != ONEUPTIME_PRODUCT_NAME => {
            replace_product_name(text, name)
        }
        _ => text.to_string(),
    }
}

/// What Node's job logs of a failed sweep: the database's own words, as node-postgres hands
/// them over as the error's message, or the error itself when the database said nothing.
pub fn error_message(err: &sqlx::Error) -> String {
    match err.as_database_error() {
        Some(db) => db.message().to_string(),
        None => err.to_string(),
    }
}
