//! The names people know the metrics of a platform by, and the things of a storage array.

use super::Platform;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// What the catalogues of the Dashboard say (`packages/Common/Types/Monitor/*MetricCatalog.ts`
/// and the platforms of `packages/Common/Types/StorageArray`): a test compares the two.
const CATALOGUES: &str = include_str!("metric_names.json");

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Catalogues {
    /// By monitor type, in the order of its catalogue.
    metrics: HashMap<String, Vec<Named>>,
    /// The name of each kind of storage array.
    storage_systems: HashMap<String, String>,
    /// What the `name` of a storage array's series names, by how the name of the metric starts:
    /// the first one that fits.
    storage_objects: Vec<(String, Option<String>)>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Named {
    metric: String,
    name: String,
    /// A storage array has several quantities in one metric: what a query for this one filters by.
    #[serde(default)]
    filtered_by: BTreeMap<String, String>,
}

static KNOWN: LazyLock<Catalogues> =
    LazyLock::new(|| serde_json::from_str(CATALOGUES).unwrap_or_default());

/// The name of a metric for people: `Pod Memory Usage`. `filters` are the attributes its query
/// filters by.
pub(super) fn metric_name(
    platform: Platform,
    metric: &str,
    filters: Option<&Map<String, Value>>,
) -> Option<&'static str> {
    let known = KNOWN.metrics.get(platform.monitor_type())?;
    let fitting = known.iter().filter(|named| named.metric == metric);
    let first = fitting.clone().next()?;
    let asks_for = |named: &&Named| {
        named.filtered_by.iter().all(|(attribute, value)| {
            let filter = filters.and_then(|filters| filters.get(attribute));
            filter.and_then(Value::as_str) == Some(value.as_str())
        })
    };
    let mut best: Option<&Named> = None;
    for named in fitting.filter(asks_for) {
        if best.is_none_or(|best| named.filtered_by.len() > best.filtered_by.len()) {
            best = Some(named);
        }
    }
    Some(&best.unwrap_or(first).name)
}

/// The name of a kind of storage array: `Pure Storage FlashArray`. One that is not known is
/// shown as its agent wrote it.
pub(super) fn storage_system(system: &str) -> &str {
    KNOWN
        .storage_systems
        .get(system)
        .map_or(system, String::as_str)
}

/// What the `name` of a series of a storage array's metric names: `Volume`, `File System`.
pub(super) fn storage_object(metric: &str) -> Option<&'static str> {
    let mut families = KNOWN.storage_objects.iter();
    let (_, object) = families.find(|(start, _)| metric.starts_with(start.as_str()))?;
    object.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_model_hooks::metric_name::stored_metric_name;
    use serde_json::json;

    #[test]
    fn a_metric_has_the_name_of_its_platforms_catalogue() {
        let name = |platform, metric| metric_name(platform, metric, None);
        assert_eq!(
            name(Platform::Kubernetes, "k8s.pod.memory.usage"),
            Some("Pod Memory Usage")
        );
        assert_eq!(name(Platform::Proxmox, "k8s.pod.memory.usage"), None);
        assert_eq!(name(Platform::Kubernetes, "checkout_queue_length"), None);
    }

    #[test]
    fn a_metric_with_several_quantities_is_named_by_its_filters() {
        let name = |filters: Value| {
            let metric = "purefa_volume_performance_latency_usec";
            metric_name(Platform::StorageArray, metric, filters.as_object())
        };
        let read = name(json!({ "dimension": "usec_per_read_op" }));
        let written = name(json!({ "dimension": "usec_per_write_op" }));
        assert_eq!(read, Some("Volume Read Latency"));
        assert_eq!(written, Some("Volume Write Latency"));
        assert_eq!(name(json!({})), read);
    }

    #[test]
    fn a_storage_array_says_what_its_series_name() {
        assert_eq!(storage_object("purefa_volume_space_bytes"), Some("Volume"));
        assert_eq!(storage_object("purefa_volume_group_space_bytes"), None);
        assert_eq!(storage_object("netapp_lun_size"), Some("LUN"));
        assert_eq!(storage_object("k8s.pod.phase"), None);
        assert_eq!(storage_system("netapp.ontap"), "NetApp ONTAP");
        assert_eq!(storage_system("acme.box"), "acme.box");
    }

    /// A query is read by the name its metric is stored under, whatever its exporter writes.
    #[test]
    fn every_metric_is_known_by_the_name_it_is_stored_under() {
        for Named { metric, .. } in KNOWN.metrics.values().flatten() {
            assert_eq!(&stored_metric_name(metric), metric);
        }
        for (start, _) in &KNOWN.storage_objects {
            assert_eq!(&stored_metric_name(start), start);
        }
        let failed = "powerstore_hardware_drive_state";
        let name = metric_name(Platform::StorageArray, failed, None);
        assert_eq!(name, Some("Drive Healthy"));
        assert_eq!(storage_object(failed), Some("Drive"));
    }

    /// The text that a field of a catalogue has: `friendlyName: translationKey("Pod Phase")`,
    /// also when it is on the line below.
    fn text_of<'a>(lines: &[&'a str], field: &str) -> Option<&'a str> {
        let value = lines.first()?.trim().strip_prefix(field)?;
        let value = value.strip_prefix(':')?;
        let is_below = value.is_empty() || value.ends_with('(');
        let value = if is_below { *lines.get(1)? } else { value };
        value.split('"').nth(1)
    }

    /// The Dashboard offers the metrics from the catalogues in TypeScript. One that is new there,
    /// or has another name, has to be so here.
    #[test]
    fn the_names_are_those_of_the_catalogues_the_dashboard_reads() {
        macro_rules! catalogue {
            ($name:literal) => {
                include_str!(concat!(
                    "../../../../../packages/Common/Types/Monitor/",
                    $name,
                    "MetricCatalog.ts"
                ))
            };
        }
        // The storage arrays' are put together from the files of their vendors.
        for (platform, typescript) in [
            (Platform::Kubernetes, catalogue!("Kubernetes")),
            (Platform::Proxmox, catalogue!("Proxmox")),
            (Platform::OpenStack, catalogue!("OpenStack")),
            (Platform::VMware, catalogue!("VMware")),
            (Platform::DockerSwarm, catalogue!("DockerSwarm")),
            (Platform::Ceph, catalogue!("Ceph")),
            (Platform::XcpNg, catalogue!("XcpNg")),
        ] {
            let lines: Vec<&str> = typescript.lines().collect();
            let mut entry = (None, None);
            let mut compared = 0;
            for (at, line) in lines.iter().enumerate() {
                if line.ends_with('{') {
                    entry = (None, None);
                }
                let (metric, name) = &mut entry;
                *metric = text_of(&lines[at..], "metricName").or(*metric);
                *name = text_of(&lines[at..], "friendlyName").or(*name);
                if let (Some(metric), Some(_)) = entry {
                    assert_eq!(metric_name(platform, metric, None), entry.1, "{metric}");
                    entry = (None, None);
                    compared += 1;
                }
            }
            assert!(compared > 9, "{platform:?}: {compared} metrics compared");
        }
    }
}
