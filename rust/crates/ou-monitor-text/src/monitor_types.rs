//! The kinds of monitor by how they are checked (`MonitorTypeHelper` in
//! `packages/Common/Types/Monitor/MonitorType.ts`). Every part of the server reads these lists, so
//! a type added here is known to all of them.

/// The types a probe checks (`MonitorTypeHelper.isProbableMonitor`).
pub const PROBED_MONITOR_TYPES: [&str; 15] = [
    "API",
    "Website",
    "IP",
    "Ping",
    "Port",
    "SSL Certificate",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "SQL Query",
    "Database",
    "External Status Page",
];

/// The types whose telemetry the server looks through on a schedule
/// (`MonitorTypeHelper.getTelemetryMonitorTypes`): the signals with a check of their own, then
/// every metric-backed type.
pub const TELEMETRY_MONITOR_TYPES: [&str; 19] = [
    "Logs",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
    "Metrics",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// The telemetry types with a check of their own, not one of metrics.
const SIGNALS: [&str; 6] = [
    "Logs",
    "Traces",
    "Exceptions",
    "Profiles",
    "Security Events",
    "AI / LLM",
];

/// Whether a probe checks monitors of the type.
pub fn is_probed_monitor_type(monitor_type: &str) -> bool {
    PROBED_MONITOR_TYPES.contains(&monitor_type)
}

/// Whether the server looks through telemetry for monitors of the type.
pub fn is_telemetry_monitor_type(monitor_type: &str) -> bool {
    TELEMETRY_MONITOR_TYPES.contains(&monitor_type)
}

/// Whether the type's check reads metrics, which a record's words read the metric of
/// (`MonitorTypeHelper.isMetricBackedMonitor`).
pub fn is_metric_backed_monitor_type(monitor_type: &str) -> bool {
    is_telemetry_monitor_type(monitor_type) && !SIGNALS.contains(&monitor_type)
}

/// Whether the type watches one resource that an agent or a collector reports on
/// (`MonitorTypeHelper.isInfrastructureMonitor`): a window without data means that the reports
/// stopped, never that all is well.
pub fn is_infrastructure_monitor_type(monitor_type: &str) -> bool {
    is_metric_backed_monitor_type(monitor_type) && monitor_type != "Metrics"
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::infrastructure::InfrastructureType;
    use std::collections::{BTreeMap, BTreeSet};

    const DASHBOARDS: &str =
        include_str!("../../../../packages/Common/Types/Monitor/MonitorType.ts");

    /// What stands between `start` and `end` in the frontends' own lists.
    fn between(start: &str, end: &str) -> &'static str {
        let after = DASHBOARDS.split_once(start).map_or("", |(_, after)| after);
        after.split_once(end).map_or("", |(part, _)| part)
    }

    /// The types that `part` of them names.
    fn named_in(part: &str) -> BTreeSet<&'static str> {
        let names = between("enum MonitorType {", "\n}").lines();
        let names: BTreeMap<&str, &str> = names
            .filter_map(|line| line.trim().strip_suffix("\",")?.split_once(" = \""))
            .collect();
        let named = part.split("MonitorType.").skip(1);
        named
            .filter_map(|rest| {
                let end = rest.find(|letter: char| !letter.is_alphanumeric())?;
                names.get(&rest[..end]).copied()
            })
            .collect()
    }

    #[test]
    fn a_type_is_checked_as_the_pages_say_it_is() {
        let probed = between("static isProbableMonitor(", "return isProbeableMonitor;");
        assert_eq!(named_in(probed), BTreeSet::from(PROBED_MONITOR_TYPES));

        let metric_backed = named_in(between("const METRIC_BACKED_MONITOR_TYPES:", "];"));
        let telemetry = named_in(between("const TELEMETRY_MONITOR_TYPES:", "];"));
        let telemetry: BTreeSet<&str> = telemetry.union(&metric_backed).copied().collect();
        assert_eq!(telemetry, BTreeSet::from(TELEMETRY_MONITOR_TYPES));

        for monitor_type in named_in(DASHBOARDS) {
            let reads_metrics = metric_backed.contains(monitor_type);
            assert_eq!(
                is_metric_backed_monitor_type(monitor_type),
                reads_metrics,
                "{monitor_type}"
            );
            let is_infrastructure = reads_metrics && monitor_type != "Metrics";
            assert_eq!(
                is_infrastructure_monitor_type(monitor_type),
                is_infrastructure,
                "{monitor_type}"
            );
            let resource = InfrastructureType::of(monitor_type);
            assert_eq!(resource.is_some(), is_infrastructure, "{monitor_type}");
        }
        assert!(!metric_backed.is_empty());
    }
}
