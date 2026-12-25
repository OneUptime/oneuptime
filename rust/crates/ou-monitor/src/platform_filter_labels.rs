//! The label by which a metric of an OpenStack cloud or of a storage array names what a monitor
//! can be narrowed to: a host, a project, a volume.
//!
//! An exporter does not name one thing alike in all its metrics. A monitor that asks for a label
//! its metric does not have reads nothing and never alerts, so the labels are those of the
//! platforms' catalogues (`getOpenStackFilterAttributes`, `getStorageArrayObjectLabel`).

use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

/// A filter by its name in the settings of a monitor, and the label it compares.
pub(crate) type FilterLabel = (String, String);

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Tables {
    open_stack: OpenStack,
    storage_arrays: Vec<StorageArrayPlatform>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OpenStack {
    unknown_metric: Vec<FilterLabel>,
    /// Every metric of the catalogue, also those with none of these labels.
    metrics: HashMap<String, Vec<FilterLabel>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StorageArrayPlatform {
    /// As the row of an array names its platform.
    system: String,
    metric_prefix: String,
    /// What its metrics call each kind of object, but for those that say otherwise.
    labels: Vec<FilterLabel>,
    /// The label of the kind of object that a metric is of, by metric.
    metrics: HashMap<String, FilterLabel>,
}

/// What the catalogues in `packages/Common` say. `RustMonitorReadsGuard.test.ts` writes it, and
/// fails when they say something else.
const TABLES: &str = include_str!("platform_filter_labels.json");

static LABELS: LazyLock<Tables> =
    LazyLock::new(|| serde_json::from_str(TABLES).unwrap_or_default());

/// The filters of a monitor of a cloud that narrow this metric. One whose label the metric does
/// not have is not among them: it leaves the metric as it is.
pub(crate) fn openstack_labels(metric: Option<&str>) -> &'static [FilterLabel] {
    let known = metric.and_then(|metric| LABELS.open_stack.metrics.get(metric));
    known.unwrap_or(&LABELS.open_stack.unknown_metric)
}

/// The filters of a monitor of a storage array that narrow this metric. The start of its name
/// says whose metric it is, for a monitor of every array too; `system` is asked for one of a
/// name that no platform has. The filter for the metric's own kind of object comes last, by the
/// label of this metric alone.
pub(crate) fn storage_array_labels(
    system: Option<&str>,
    metric: Option<&str>,
) -> impl Iterator<Item = &'static FilterLabel> {
    let platforms = &LABELS.storage_arrays;
    let metric = metric.unwrap_or_default();
    let by_metric = platforms
        .iter()
        .find(|platform| metric.starts_with(platform.metric_prefix.as_str()));
    let by_system = || {
        platforms
            .iter()
            .find(|platform| Some(platform.system.as_str()) == system)
    };
    let platform = by_metric.or_else(by_system).or(platforms.first());
    let of_own_kind = platform.and_then(|platform| platform.metrics.get(metric));
    let own_filter = of_own_kind.map(|(filter, _)| filter);
    platform
        .into_iter()
        .flat_map(|platform| &platform.labels)
        .filter(move |(filter, _)| own_filter != Some(filter))
        .chain(of_own_kind)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The labels a filter compares: one, or none when it leaves the metric as it is. A metric
    /// that is asked for two of them has only one, and nothing is read.
    fn labels_of<'a>(
        labels: impl IntoIterator<Item = &'a FilterLabel>,
        filter: &str,
    ) -> Vec<&'a str> {
        let of_filter = labels.into_iter().filter(|(name, _)| name == filter);
        of_filter.map(|(_, label)| label.as_str()).collect()
    }

    #[test]
    fn a_cloud_is_narrowed_by_the_label_each_metric_has() {
        for (metric, filter, label) in [
            (
                "openstack_nova_agent_state",
                "hypervisorName",
                Some("hostname"),
            ),
            (
                "openstack_nova_agent_state",
                "availabilityZone",
                Some("zone"),
            ),
            ("openstack_nova_agent_state", "projectId", None),
            (
                "openstack_neutron_agent_state",
                "availabilityZone",
                Some("availability_zone"),
            ),
            (
                "openstack_nova_vcpus_available",
                "hypervisorName",
                Some("hostname"),
            ),
            (
                "openstack_nova_server_status",
                "hypervisorName",
                Some("hypervisor_hostname"),
            ),
            (
                "openstack_neutron_floating_ip",
                "projectId",
                Some("project_id"),
            ),
            ("openstack_cinder_volume_gb", "projectId", Some("tenant_id")),
            (
                "openstack.instance.cpu.utilization",
                "projectId",
                Some("openstack.project.id"),
            ),
            // Whether Nova answers is said for no host and no service.
            ("openstack_nova_up", "hypervisorName", None),
            ("openstack_nova_up", "serviceName", None),
            // No catalogue knows it: the first label of each.
            ("my_own_metric", "hypervisorName", Some("hostname")),
            ("my_own_metric", "projectId", Some("tenant_id")),
        ] {
            let labels = openstack_labels(Some(metric));
            let label = Vec::from_iter(label);
            assert_eq!(labels_of(labels, filter), label, "{metric}: {filter}");
        }
        assert_eq!(
            labels_of(openstack_labels(None), "serviceName"),
            ["service"]
        );
    }

    #[test]
    fn a_storage_array_is_narrowed_by_the_label_of_its_platform_and_metric() {
        let of_own = "a_metric_of_my_own";
        for (system, metric, filter, label) in [
            ("netapp.ontap", of_own, "volumeName", Some("volume")),
            ("dell.powermax", of_own, "componentName", Some("component")),
            ("hpe.3par", of_own, "volumeName", Some("volume")),
            ("hpe.nimble", of_own, "componentName", Some("component")),
            ("dell.powerscale", of_own, "fileSystemName", Some("quota")),
            // It has no volumes.
            ("dell.powerscale", of_own, "volumeName", None),
            (
                "purestorage.flashblade",
                of_own,
                "componentName",
                Some("name"),
            ),
            (
                "purestorage.flasharray",
                of_own,
                "componentName",
                Some("component_name"),
            ),
            // Nobody knows this platform: the first one's labels.
            ("acme.box", of_own, "hostName", Some("host")),
            // Some metrics name their own kind of object in another way.
            (
                "netapp.ontap",
                "netapp_nic_util_percent",
                "componentName",
                Some("nic"),
            ),
            (
                "netapp.ontap",
                "netapp_nic_util_percent",
                "volumeName",
                Some("volume"),
            ),
            (
                "dell.powerstore",
                "powerstore_fc_port_is_link_up",
                "componentName",
                Some("fc_port_id"),
            ),
            (
                "purestorage.flasharray",
                "purefa_pod_replica_links_lag_max_msec",
                "podName",
                Some("local_pod"),
            ),
            (
                "purestorage.flasharray",
                "purefa_network_interface_performance_errors",
                "componentName",
                Some("name"),
            ),
            // The metric says whose it is, also to a monitor of every array.
            (
                "",
                "netapp_volume_size_available",
                "volumeName",
                Some("volume"),
            ),
            (
                "",
                "powerscale_drive_size_bytes",
                "componentName",
                Some("drive"),
            ),
        ] {
            let labels = storage_array_labels(Some(system), Some(metric));
            assert_eq!(
                labels_of(labels, filter),
                Vec::from_iter(label),
                "{system}: {metric}: {filter}"
            );
        }
    }
}
