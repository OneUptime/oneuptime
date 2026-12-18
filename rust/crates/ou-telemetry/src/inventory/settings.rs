//! The settings the inventory writers and discovery read, each registered in
//! `Scripts/Settings`: read from the app's own environment by
//! [`ProductionOtlpConfig::apply_env`](crate::production::ProductionOtlpConfig::apply_env)
//! and handed over once, when the ingest is built, as the snapshot throttle is. An empty
//! `EnvSource` holds none of them, and the process environment lacks what `--env-file`
//! loaded, so neither is read here.

use super::js::{js_number, js_parse_int};
use crate::pipelines::trim_js;
use ou_config::EnvSource;
use parking_lot::RwLock;
use std::sync::LazyLock;

/// `VMWARE_INVENTORY_STALE_MINUTES`: how long a vCenter's object may go unseen.
pub const VMWARE_INVENTORY_STALE_MINUTES_ENV: &str = "VMWARE_INVENTORY_STALE_MINUTES";
/// `PVE_NATIVE_NODE_SILENCE_DETECTION`: whether a Proxmox node that stopped pushing is marked.
pub const PVE_NATIVE_NODE_SILENCE_DETECTION_ENV: &str = "PVE_NATIVE_NODE_SILENCE_DETECTION";
/// `PVE_SILENT_NODE_RETENTION_HOURS`: how long such a node stays on its cluster's roster.
pub const PVE_SILENT_NODE_RETENTION_HOURS_ENV: &str = "PVE_SILENT_NODE_RETENTION_HOURS";
/// `CLOUD_RESOURCE_AUTO_CREATE_BUDGET`: how many live resources discovery may create.
pub const CLOUD_RESOURCE_AUTO_CREATE_BUDGET_ENV: &str = "CLOUD_RESOURCE_AUTO_CREATE_BUDGET";

/// `VMwareResourceService.getStaleThresholdMinutes`' default.
const DEFAULT_VMWARE_STALE_MINUTES: f64 = 15.0;
/// `getSilentNodeRetentionHours`' default: a week.
const DEFAULT_SILENT_NODE_RETENTION_HOURS: i64 = 7 * 24;
/// The most hours a roster keeps a silent node for, so its cutoff stays a date.
const MAX_SILENT_NODE_RETENTION_HOURS: f64 = 1_000_000.0;
/// `DEFAULT_MONITORED_RESOURCE_AUTO_CREATE_BUDGET`.
pub const DEFAULT_CLOUD_RESOURCE_AUTO_CREATE_BUDGET: i64 = 5_000;

/// What the four settings say, as Node read each of them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InventorySettings {
    /// `VMwareResourceService.getStaleThresholdMinutes`: a whole number of at least 5
    /// minutes, else 15.
    pub vmware_stale_minutes: f64,
    /// `isProxmoxSilentNodeDetectionEnabled`: on unless the setting says `false`.
    pub proxmox_silent_node_detection: bool,
    /// `getSilentNodeRetentionHours`: a whole number of at least one hour, else a week.
    pub proxmox_silent_node_retention_hours: i64,
    /// `getMonitoredResourceAutoCreateBudget`: an integer, raised to 0 (which turns
    /// resource discovery off), else 5000.
    pub cloud_resource_auto_create_budget: i64,
}

impl Default for InventorySettings {
    fn default() -> Self {
        Self {
            vmware_stale_minutes: DEFAULT_VMWARE_STALE_MINUTES,
            proxmox_silent_node_detection: true,
            proxmox_silent_node_retention_hours: DEFAULT_SILENT_NODE_RETENTION_HOURS,
            cloud_resource_auto_create_budget: DEFAULT_CLOUD_RESOURCE_AUTO_CREATE_BUDGET,
        }
    }
}

impl InventorySettings {
    /// The settings `env` gives, each read by Node's rule; what is unset is its default.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            vmware_stale_minutes: vmware_stale_minutes(env.get(VMWARE_INVENTORY_STALE_MINUTES_ENV)),
            proxmox_silent_node_detection: proxmox_silent_node_detection(
                env.get(PVE_NATIVE_NODE_SILENCE_DETECTION_ENV),
            ),
            proxmox_silent_node_retention_hours: proxmox_silent_node_retention_hours(
                env.get(PVE_SILENT_NODE_RETENTION_HOURS_ENV),
            ),
            cloud_resource_auto_create_budget: cloud_resource_auto_create_budget(
                env.get(CLOUD_RESOURCE_AUTO_CREATE_BUDGET_ENV),
            ),
        }
    }
}

static CURRENT: LazyLock<RwLock<InventorySettings>> =
    LazyLock::new(|| RwLock::new(InventorySettings::default()));

/// Sets this process's settings. Called once, when the ingest is built.
pub fn configure(settings: InventorySettings) {
    *CURRENT.write() = settings;
}

/// This process's settings: the defaults until the ingest is built.
pub fn current() -> InventorySettings {
    *CURRENT.read()
}

/// `getStaleThresholdMinutes`: `parseInt(raw, 10)` of at least 5, else 15.
fn vmware_stale_minutes(raw: Option<&str>) -> f64 {
    raw.filter(|raw| !raw.is_empty())
        .and_then(js_parse_int)
        .filter(|minutes| *minutes >= 5.0)
        .unwrap_or(DEFAULT_VMWARE_STALE_MINUTES)
}

/// `isProxmoxSilentNodeDetectionEnabled`: off only for `false`, whatever its case and the
/// white space around it.
fn proxmox_silent_node_detection(raw: Option<&str>) -> bool {
    !raw.is_some_and(|raw| raw.trim().eq_ignore_ascii_case("false"))
}

/// `getSilentNodeRetentionHours`: `parseInt(raw, 10)` of at least 1, else a week.
fn proxmox_silent_node_retention_hours(raw: Option<&str>) -> i64 {
    raw.filter(|raw| !raw.is_empty())
        .and_then(js_parse_int)
        .filter(|hours| *hours >= 1.0 && *hours <= MAX_SILENT_NODE_RETENTION_HOURS)
        // A whole number in range, checked above.
        .map_or(DEFAULT_SILENT_NODE_RETENTION_HOURS, |hours| hours as i64)
}

/// `readIntegerEnv({ min: 0 })`: unset or blank is the default; `Number(raw)` that is not
/// a finite integer is the default too; below 0 is 0.
fn cloud_resource_auto_create_budget(raw: Option<&str>) -> i64 {
    let Some(raw) = raw.filter(|raw| !trim_js(raw).is_empty()) else {
        return DEFAULT_CLOUD_RESOURCE_AUTO_CREATE_BUDGET;
    };
    let parsed = js_number(raw);
    if !parsed.is_finite() || parsed.fract() != 0.0 {
        return DEFAULT_CLOUD_RESOURCE_AUTO_CREATE_BUDGET;
    }
    // A whole number; one past i64 saturates, as no project holds that many.
    parsed.max(0.0) as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(pairs: &[(&str, &str)]) -> InventorySettings {
        InventorySettings::from_env(&EnvSource::from_pairs(pairs.iter().copied()))
    }

    #[test]
    fn what_is_not_set_is_nodes_default() {
        assert_eq!(settings(&[]), InventorySettings::default());
        assert_eq!(
            InventorySettings::default(),
            InventorySettings {
                vmware_stale_minutes: 15.0,
                proxmox_silent_node_detection: true,
                proxmox_silent_node_retention_hours: 168,
                cloud_resource_auto_create_budget: 5_000,
            }
        );
    }

    #[test]
    fn reads_what_the_apps_environment_sets() {
        let read = settings(&[
            (VMWARE_INVENTORY_STALE_MINUTES_ENV, "30"),
            (PVE_NATIVE_NODE_SILENCE_DETECTION_ENV, "false"),
            (PVE_SILENT_NODE_RETENTION_HOURS_ENV, "48"),
            (CLOUD_RESOURCE_AUTO_CREATE_BUDGET_ENV, "250"),
        ]);
        assert_eq!(
            read,
            InventorySettings {
                vmware_stale_minutes: 30.0,
                proxmox_silent_node_detection: false,
                proxmox_silent_node_retention_hours: 48,
                cloud_resource_auto_create_budget: 250,
            }
        );
    }

    #[test]
    fn vmware_staleness_is_parse_int_of_at_least_five_minutes() {
        let minutes = |raw: &str| vmware_stale_minutes(Some(raw));
        assert_eq!(minutes("5"), 5.0);
        assert_eq!(minutes("20 minutes"), 20.0);
        assert_eq!(minutes("7.9"), 7.0);
        assert_eq!(minutes("4"), 15.0);
        assert_eq!(minutes("-30"), 15.0);
        assert_eq!(minutes("soon"), 15.0);
        assert_eq!(minutes(""), 15.0);
        assert_eq!(vmware_stale_minutes(None), 15.0);
    }

    #[test]
    fn silent_proxmox_nodes_are_marked_unless_the_setting_says_false() {
        assert!(proxmox_silent_node_detection(None));
        assert!(proxmox_silent_node_detection(Some("")));
        assert!(proxmox_silent_node_detection(Some("true")));
        assert!(proxmox_silent_node_detection(Some("0")));
        assert!(proxmox_silent_node_detection(Some("no")));
        assert!(!proxmox_silent_node_detection(Some("false")));
        assert!(!proxmox_silent_node_detection(Some(" FALSE \n")));
    }

    #[test]
    fn a_silent_nodes_retention_is_parse_int_of_at_least_an_hour() {
        let hours = |raw: &str| proxmox_silent_node_retention_hours(Some(raw));
        assert_eq!(hours("1"), 1);
        assert_eq!(hours("72h"), 72);
        assert_eq!(hours("0"), 168);
        assert_eq!(hours("-5"), 168);
        assert_eq!(hours("a while"), 168);
        assert_eq!(hours("1000000"), 1_000_000);
        assert_eq!(hours("1000001"), 168);
        assert_eq!(proxmox_silent_node_retention_hours(None), 168);
    }

    #[test]
    fn the_budget_is_an_integer_raised_to_zero_as_read_integer_env_reads_it() {
        let budget = |raw: &str| cloud_resource_auto_create_budget(Some(raw));
        assert_eq!(budget("250"), 250);
        assert_eq!(budget(" 250 "), 250);
        assert_eq!(budget("0"), 0);
        // Below the minimum is the minimum, which turns resource discovery off.
        assert_eq!(budget("-5"), 0);
        // `Number(...)` reads these as whole numbers too.
        assert_eq!(budget("1e3"), 1_000);
        assert_eq!(budget("0x10"), 16);
        assert_eq!(budget("2.0"), 2);
        // Not an integer, or not a number: the default.
        assert_eq!(budget("2.5"), 5_000);
        assert_eq!(budget("250 resources"), 5_000);
        assert_eq!(budget("Infinity"), 5_000);
        assert_eq!(budget("   "), 5_000);
        assert_eq!(cloud_resource_auto_create_budget(None), 5_000);
    }

    #[test]
    fn the_settings_handed_over_are_the_ones_read() {
        let read = settings(&[(CLOUD_RESOURCE_AUTO_CREATE_BUDGET_ENV, "12")]);
        configure(read);
        assert_eq!(current(), read);
        assert_eq!(current().cloud_resource_auto_create_budget, 12);
    }
}
