//! WHICH INSTANCES' SERIES A CLOUD KEEPS, AND THE BUSIEST INSTANCES ON A HYPERVISOR (the choice's
//! words, and pure ranking & merging, from Node's `Types/OpenStack/OpenStackInstanceMetrics.ts`).

use crate::capacity::compare_f64_desc;
use ou_kubernetes::js_builtins::locale_compare_default;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// Which instances' series a cloud keeps (`OpenStackInstanceMetricsMode`), in the words that its
/// settings hold and a probe is handed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstanceMetricsMode {
    /// Every one while the cloud is small, and none past that.
    #[default]
    Automatic,
    All,
    /// Those of the projects and aggregates somebody chose.
    Selected,
    Off,
}

impl InstanceMetricsMode {
    /// The mode that this word is for.
    pub fn of(word: &str) -> Option<Self> {
        Self::deserialize(Value::from(word)).ok()
    }
}

/// Hypervisor attribute on instance/hypervisor usage series (`OPENSTACK_HYPERVISOR_ATTRIBUTE`).
pub const HYPERVISOR_ATTRIBUTE: &str = "hostname";

/// Instance ID attribute on instance usage series (`OPENSTACK_INSTANCE_ID_ATTRIBUTE`).
pub const INSTANCE_ID_ATTRIBUTE: &str = "openstack.instance.id";

/// CPU threads in use (`OpenStackInstanceMetric.CpuUsage`).
pub const INSTANCE_METRIC_CPU_USAGE: &str = "openstack.instance.cpu.usage";
/// CPU share of own vCPUs (`OpenStackInstanceMetric.CpuUtilization`).
pub const INSTANCE_METRIC_CPU_UTILIZATION: &str = "openstack.instance.cpu.utilization";
/// CPU steal/contention percent (`OpenStackInstanceMetric.CpuContention`).
pub const INSTANCE_METRIC_CPU_CONTENTION: &str = "openstack.instance.cpu.contention";
/// Resident memory bytes (`OpenStackInstanceMetric.MemoryResident`).
pub const INSTANCE_METRIC_MEMORY_RESIDENT: &str = "openstack.instance.memory.resident";

/// Hypervisor usage metrics whose alerts name busiest instances (`OpenStackHypervisorMetric`).
pub const HYPERVISOR_USAGE_METRICS: [&str; 5] = [
    "openstack.hypervisor.instances.cpu.usage",
    "openstack.hypervisor.instances.cpu.utilization",
    "openstack.hypervisor.instances.memory.resident",
    "openstack.hypervisor.instances.memory.utilization",
    "openstack.hypervisor.instances.reporting",
];

/// How many busiest instances an alert names (`BUSIEST_INSTANCES_IN_AN_ALERT`).
pub const BUSIEST_INSTANCES_IN_AN_ALERT: usize = 5;

/// Window read for busiest instances in minutes (`BUSIEST_INSTANCES_WINDOW_MINUTES`).
pub const BUSIEST_INSTANCES_WINDOW_MINUTES: i64 = 15;

/// One instance's usage readings (`OpenStackInstanceUsageReading`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceUsageReading {
    /// Instance UUID.
    pub instance_id: String,
    /// CPU threads in use.
    pub cpu_cores: Option<f64>,
    /// CPU utilization percent.
    pub cpu_percent: Option<f64>,
    /// CPU contention / steal percent.
    pub contention_percent: Option<f64>,
    /// Resident memory bytes.
    pub memory_resident_bytes: Option<f64>,
}

/// One of a hypervisor's busiest instances with its inventory display name
/// (`OpenStackBusyInstance`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusyInstance {
    /// Usage readings.
    #[serde(flatten)]
    pub reading: InstanceUsageReading,
    /// Display name from `OpenStackResource`.
    pub name: Option<String>,
}

/// `mergeOpenStackInstanceUsage`: combines per-metric maps into one reading per instance.
pub fn merge_instance_usage(
    cpu_cores: &HashMap<String, f64>,
    cpu_percent: &HashMap<String, f64>,
    contention_percent: &HashMap<String, f64>,
    memory_resident_bytes: &HashMap<String, f64>,
) -> Vec<InstanceUsageReading> {
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for map in [
        cpu_cores,
        cpu_percent,
        contention_percent,
        memory_resident_bytes,
    ] {
        for key in map.keys() {
            ids.insert(key.as_str());
        }
    }
    ids.into_iter()
        .map(|id| InstanceUsageReading {
            instance_id: id.to_string(),
            cpu_cores: cpu_cores.get(id).copied(),
            cpu_percent: cpu_percent.get(id).copied(),
            contention_percent: contention_percent.get(id).copied(),
            memory_resident_bytes: memory_resident_bytes.get(id).copied(),
        })
        .collect()
}

/// `rankOpenStackInstancesByCpu`: highest `cpuCores` first, then `memoryResidentBytes`, then
/// `instanceId` locale order, truncated to `limit`.
pub fn rank_instances_by_cpu(
    readings: &[InstanceUsageReading],
    limit: usize,
) -> Vec<InstanceUsageReading> {
    let mut sorted = readings.to_vec();
    sorted.sort_by(|first, second| {
        compare_f64_desc(
            first.cpu_cores.unwrap_or(-1.0),
            second.cpu_cores.unwrap_or(-1.0),
        )
        .then_with(|| {
            compare_f64_desc(
                first.memory_resident_bytes.unwrap_or(-1.0),
                second.memory_resident_bytes.unwrap_or(-1.0),
            )
        })
        .then_with(|| locale_compare_default(&first.instance_id, &second.instance_id))
    });
    sorted.truncate(limit);
    sorted
}

/// Whether any of `metric_names` is a hypervisor real-load usage metric.
pub fn is_hypervisor_usage_monitor(metric_names: &[String]) -> bool {
    metric_names
        .iter()
        .any(|name| HYPERVISOR_USAGE_METRICS.contains(&name.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A cloud's settings, the server and every probe go by these words.
    #[test]
    fn which_instances_series_a_cloud_keeps_is_said_in_four_words() {
        let words = ["automatic", "all", "selected", "off"];
        let modes = words.map(InstanceMetricsMode::of);
        assert_eq!(
            modes,
            [
                Some(InstanceMetricsMode::Automatic),
                Some(InstanceMetricsMode::All),
                Some(InstanceMetricsMode::Selected),
                Some(InstanceMetricsMode::Off),
            ]
        );
        assert_eq!(json!(modes), json!(words));
        for word in ["", "All", "everything"] {
            assert_eq!(InstanceMetricsMode::of(word), None);
        }
    }

    #[test]
    fn merges_and_ranks_busiest_instances_by_cpu_then_memory() {
        let cpu = HashMap::from([("a".to_string(), 1.2), ("b".to_string(), 3.8)]);
        let pct = HashMap::new();
        let steal = HashMap::from([("b".to_string(), 24.6)]);
        let mem = HashMap::from([
            ("c".to_string(), 1024.0),
            ("d".to_string(), 2048.0),
            ("e".to_string(), 2048.0),
        ]);
        let merged = merge_instance_usage(&cpu, &pct, &steal, &mem);
        let ranked = rank_instances_by_cpu(&merged, 5);
        assert_eq!(ranked.len(), 5);
        assert_eq!(ranked[0].instance_id, "b");
        assert_eq!(ranked[1].instance_id, "a");
        assert_eq!(ranked[2].instance_id, "d");
        assert_eq!(ranked[3].instance_id, "e");
        assert_eq!(ranked[4].instance_id, "c");

        assert!(is_hypervisor_usage_monitor(&[
            "openstack.hypervisor.instances.cpu.usage".to_string()
        ]));
        assert!(!is_hypervisor_usage_monitor(&[
            "openstack_nova_up".to_string()
        ]));
    }

    #[test]
    fn rank_instances_by_cpu_handles_nan_and_infinity_without_panicking() {
        let readings: Vec<InstanceUsageReading> = (0..32)
            .map(|i| InstanceUsageReading {
                instance_id: format!("inst-{i:02}"),
                cpu_cores: match i % 4 {
                    0 => Some(f64::NAN),
                    1 => Some(f64::INFINITY),
                    2 => Some(i as f64),
                    _ => None,
                },
                cpu_percent: None,
                contention_percent: None,
                memory_resident_bytes: if i % 3 == 0 {
                    Some(f64::NAN)
                } else {
                    Some(1024.0)
                },
            })
            .collect();
        let ranked = rank_instances_by_cpu(&readings, 10);
        assert_eq!(ranked.len(), 10);
        assert_eq!(ranked[0].cpu_cores, Some(f64::INFINITY));
    }
}
