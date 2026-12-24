//! The few rules of Node's `OpenStackHealthRules.ts` and `OpenStackResourceKind.ts` that
//! capacity reads.

pub use ou_monitor_text::record_text::short_host_name;

/// A service Nova reports down (`OPENSTACK_SERVICE_STATUS_DOWN`).
pub const SERVICE_STATUS_DOWN: &str = "down";
/// A service that was stopped (`OPENSTACK_SERVICE_STATUS_STOPPED`).
pub const SERVICE_STATUS_STOPPED: &str = "stopped";

/// Where a hypervisor's instances read as saturating its CPU, in percent
/// (`OPENSTACK_HYPERVISOR_CPU_SATURATED_PERCENT`).
pub const HYPERVISOR_CPU_SATURATED_PERCENT: f64 = 90.0;
/// Where they read as pressing on its memory (`OPENSTACK_HYPERVISOR_MEMORY_PRESSURE_PERCENT`).
pub const HYPERVISOR_MEMORY_PRESSURE_PERCENT: f64 = 90.0;

/// `isOpenStackAdminDisabled`: someone disabled it.
pub fn is_admin_disabled(admin_state: Option<&str>) -> bool {
    matches!(admin_state, Some("disabled" | "down"))
}

/// `isOpenStackServiceDown`: down or stopped, and not because someone disabled it.
pub fn is_service_down(status: Option<&str>, admin_state: Option<&str>) -> bool {
    matches!(status, Some(SERVICE_STATUS_DOWN | SERVICE_STATUS_STOPPED))
        && !is_admin_disabled(admin_state)
}

/// `percentOf`: a share of a whole in percent, or `None` with no whole to share.
pub fn percent_of(part: Option<f64>, whole: Option<f64>) -> Option<f64> {
    let (part, whole) = (part?, whole?);
    (part.is_finite() && whole.is_finite() && whole > 0.0).then_some((part / whole) * 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_is_named_as_nova_names_its_service() {
        assert_eq!(
            short_host_name(Some("compute-01.example.internal")),
            "compute-01"
        );
        assert_eq!(short_host_name(Some(" compute-01 ")), "compute-01");
        assert_eq!(short_host_name(Some("10.0.0.7")), "10.0.0.7");
        assert_eq!(short_host_name(Some("fe80::1")), "fe80::1");
        assert_eq!(short_host_name(Some(".hidden")), ".hidden");
        assert_eq!(short_host_name(None), "");
    }

    #[test]
    fn a_service_is_down_unless_someone_disabled_it() {
        assert!(is_service_down(Some("down"), None));
        assert!(is_service_down(Some("stopped"), Some("enabled")));
        assert!(!is_service_down(Some("down"), Some("disabled")));
        assert!(!is_service_down(Some("up"), None));
        assert!(is_admin_disabled(Some("down")));
        assert!(!is_admin_disabled(Some("enabled")));
    }

    #[test]
    fn a_share_needs_a_whole() {
        assert_eq!(percent_of(Some(1.0), Some(4.0)), Some(25.0));
        assert_eq!(percent_of(Some(1.0), Some(0.0)), None);
        assert_eq!(percent_of(None, Some(4.0)), None);
        assert_eq!(percent_of(Some(f64::NAN), Some(4.0)), None);
    }
}
