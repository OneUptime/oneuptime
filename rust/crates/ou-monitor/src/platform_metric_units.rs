//! What unit the values of a platform's metrics are in (`PlatformMetricUnitUtil.ts`).
//!
//! A threshold of 50 GB is compared with bytes only when the metric is known to be in bytes, and
//! what its source declares does not always say so: a Prometheus exporter declares nothing, and
//! the kubelet calls a number of cores a share. The platforms' catalogues were written against
//! what their agents send, so they are asked first, and the declared unit only for what they do
//! not know.

use serde_json::{Map, Value};
use std::collections::HashMap;
use std::sync::LazyLock;

/// Metric names by the unit of their values, by monitor type.
type Catalogues = HashMap<&'static str, HashMap<&'static str, Vec<&'static str>>>;

/// What `packages/Common/Types/Monitor/*MetricCatalog.ts` say, with a ratio as the unit "1" and
/// without the metrics that count things: a test compares the two.
const CATALOGUES: &str = include_str!("platform_metric_units.json");

/// The unit by monitor type and metric name.
static UNITS: LazyLock<HashMap<(&'static str, &'static str), &'static str>> = LazyLock::new(|| {
    let catalogues: Catalogues = serde_json::borrowed_from_str(CATALOGUES).unwrap_or_default();
    let mut units = HashMap::new();
    for (monitor_type, names_by_unit) in catalogues {
        for (unit, names) in names_by_unit {
            units.extend(names.into_iter().map(|name| ((monitor_type, name), unit)));
        }
    }
    units
});

/// The one metric that holds sizes and a share, told apart by an attribute: its name, and the
/// attribute's name and value where it is the share.
const SIZE_OR_SHARE: (&str, &str, &str) = (
    "purefb_file_systems_space_bytes",
    "space",
    "available_ratio",
);

/// The unit that a platform's own catalogue has for a metric. `attributes` are those that the
/// query filters by.
pub(crate) fn catalogue_unit(
    monitor_type: &str,
    metric_name: &str,
    attributes: Option<&Map<String, Value>>,
) -> Option<&'static str> {
    let unit = UNITS.get(&(monitor_type, metric_name)).copied()?;
    let (name, attribute, value) = SIZE_OR_SHARE;
    let is_share = metric_name == name
        && attributes
            .and_then(|attributes| attributes.get(attribute)?.as_str())
            .is_some_and(|filtered_by| filtered_by == value);
    Some(if is_share { "1" } else { unit })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::criteria_types::monitor_type;
    use serde_json::json;

    #[test]
    fn a_metric_has_the_unit_of_its_platforms_catalogue() {
        for (monitor_type, metric, expected) in [
            (
                monitor_type::KUBERNETES,
                "k8s.node.cpu.utilization",
                Some("cores"),
            ),
            (
                monitor_type::KUBERNETES,
                "k8s.pod.memory.usage",
                Some("bytes"),
            ),
            // It counts restarts, as its declared unit says.
            (monitor_type::KUBERNETES, "k8s.container.restarts", None),
            (monitor_type::KUBERNETES, "container.memory.percent", None),
            (monitor_type::DOCKER, "container.memory.percent", Some("%")),
            (monitor_type::HOST, "system.memory.utilization", Some("1")),
            (monitor_type::METRICS, "system.memory.utilization", None),
            (
                monitor_type::STORAGE_ARRAY,
                "netapp_volume_size_available",
                Some("bytes"),
            ),
        ] {
            assert_eq!(
                catalogue_unit(monitor_type, metric, None),
                expected,
                "{monitor_type}: {metric}"
            );
        }
    }

    #[test]
    fn the_space_of_a_file_system_is_a_size_or_a_share() {
        for (attributes, unit) in [
            (json!({}), "bytes"),
            (json!({ "space": "total_physical" }), "bytes"),
            (json!({ "space": "available_ratio" }), "1"),
        ] {
            let name = "purefb_file_systems_space_bytes";
            assert_eq!(
                catalogue_unit(monitor_type::STORAGE_ARRAY, name, attributes.as_object()),
                Some(unit),
                "{attributes}"
            );
        }
    }

    /// The text between the quotes of `<field>: "<text>"`.
    fn text_of<'a>(line: &'a str, field: &str) -> Option<&'a str> {
        let value = line.trim().strip_prefix(field)?.strip_prefix(": \"")?;
        value.split('"').next()
    }

    /// The Dashboard offers the units of a metric from the catalogues in TypeScript. A metric that
    /// is new there, or in another unit, has to be so here.
    #[test]
    fn the_units_are_those_of_the_catalogues_the_dashboard_reads() {
        macro_rules! catalogue {
            ($name:literal) => {
                include_str!(concat!(
                    "../../../../packages/Common/Types/Monitor/",
                    $name,
                    "MetricCatalog.ts"
                ))
            };
        }
        // The storage arrays' are put together from the files of their vendors.
        for (monitor_type, typescript) in [
            (monitor_type::CEPH, catalogue!("Ceph")),
            (monitor_type::DOCKER, catalogue!("Docker")),
            (monitor_type::DOCKER_SWARM, catalogue!("DockerSwarm")),
            (monitor_type::HOST, catalogue!("Host")),
            (monitor_type::IOT_DEVICE, catalogue!("Iot")),
            (monitor_type::KUBERNETES, catalogue!("Kubernetes")),
            (monitor_type::OPENSTACK, catalogue!("OpenStack")),
            (monitor_type::PODMAN, catalogue!("Podman")),
            (monitor_type::PROXMOX, catalogue!("Proxmox")),
            (monitor_type::VMWARE, catalogue!("VMware")),
            (monitor_type::XCP_NG, catalogue!("XcpNg")),
        ] {
            let mut metric = None;
            let mut compared = 0;
            for line in typescript.lines() {
                metric = text_of(line, "metricName").or(metric);
                let Some((name, unit)) = metric.zip(text_of(line, "unit")) else {
                    continue;
                };
                let expected = match unit {
                    "" | "count" => None,
                    "ratio" | "fraction" => Some("1"),
                    unit => Some(unit),
                };
                let unit = catalogue_unit(monitor_type, name, None);
                assert_eq!(unit, expected, "{monitor_type}: {name}");
                metric = None;
                compared += 1;
            }
            assert!(compared > 4, "{monitor_type}: {compared} metrics compared");
        }
    }
}
