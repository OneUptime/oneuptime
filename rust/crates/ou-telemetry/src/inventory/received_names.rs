//! Series and attributes a collector names its own way, filed under the names the pages, the
//! monitors and the inventories read (Node's `KubernetesPodVolumeNames` and
//! `DockerSwarmTaskLabelNames`).

use super::snapshot::text_label;
use crate::otlp_codec::{AnyValue, KeyValue, OtlpMetric, OtlpMetricData, ResourceMetrics};
use std::borrow::Cow;
use std::collections::BTreeSet;

/// `KUBERNETES_POD_VOLUME_ATTRIBUTE_NAMES`.
const POD_VOLUME_ATTRIBUTES: [(&str, &str); 2] = [
    ("k8s.pod.volume.name", "k8s.volume.name"),
    ("k8s.pod.volume.type", "k8s.volume.type"),
];

/// `KUBERNETES_POD_VOLUME_METRIC_NAMES`: each series' name in the semantic conventions, the
/// kubelet receiver's and its unit.
const POD_VOLUME_METRICS: [(&str, &str, &str); 5] = [
    ("k8s.pod.volume.available", "k8s.volume.available", "By"),
    ("k8s.pod.volume.capacity", "k8s.volume.capacity", "By"),
    ("k8s.pod.volume.inode.count", "k8s.volume.inodes", "1"),
    ("k8s.pod.volume.inode.free", "k8s.volume.inodes.free", "1"),
    ("k8s.pod.volume.inode.used", "k8s.volume.inodes.used", "1"),
];

/// `DOCKER_SWARM_TASK_LABEL_ATTRIBUTE_NAMES`.
const SWARM_TASK_LABELS: [(&str, &str); 2] = [
    (
        "container.label.com.docker.swarm.service.name",
        "docker.swarm.service.name",
    ),
    (
        "container.label.com.docker.swarm.node.id",
        "docker.swarm.node.id",
    ),
];

fn set_text(attributes: &mut Vec<KeyValue>, key: &str, value: String) {
    attributes.retain(|attribute| attribute.key != key);
    attributes.push(KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value),
    });
}

/// Files a pod's volume readings, and a Swarm task's service and node, under the names they
/// are read by; a resource that names neither is left as it was received.
pub fn file_under_read_names(resource_metrics: &mut Cow<'_, ResourceMetrics>) {
    let attributes = super::attributes_of(resource_metrics);
    let mut renamed: Vec<(&str, String)> = Vec::new();
    for (sent, read) in POD_VOLUME_ATTRIBUTES {
        if let Some(value) = text_label(attributes, sent) {
            let is_filed = attributes
                .iter()
                .filter(|attribute| attribute.key == read)
                .map(|attribute| &attribute.value)
                .eq([&AnyValue::String(value.to_string())]);
            if !is_filed {
                renamed.push((read, value.to_string()));
            }
        }
    }
    if text_label(attributes, "docker.swarm.cluster.name").is_some() {
        for (sent, read) in SWARM_TASK_LABELS {
            if let (Some(value), None) =
                (text_label(attributes, sent), text_label(attributes, read))
            {
                renamed.push((read, value.to_string()));
            }
        }
    }
    if !renamed.is_empty() {
        if let Some(resource) = resource_metrics.to_mut().resource.as_mut() {
            for (key, value) in renamed {
                set_text(&mut resource.attributes, key, value);
            }
        }
    }

    let metrics = || {
        resource_metrics
            .scope_metrics
            .iter()
            .flat_map(|scope| &scope.metrics)
    };
    if !metrics().any(|metric| pod_volume_series(&metric.name).is_some()) {
        return;
    }
    // A collector that sends both is read once, by the receiver's.
    let mut filed: BTreeSet<String> = metrics().map(|metric| metric.name.clone()).collect();
    for scope in &mut resource_metrics.to_mut().scope_metrics {
        scope.metrics.retain_mut(|metric| {
            let Some((read, unit)) = pod_volume_series(&metric.name) else {
                return true;
            };
            if !filed.insert(read.to_string()) {
                return false;
            }
            file_metric(metric, read, unit);
            true
        });
    }
}

fn pod_volume_series(name: &str) -> Option<(&'static str, &'static str)> {
    POD_VOLUME_METRICS
        .iter()
        .find(|(sent, ..)| *sent == name)
        .map(|(_, read, unit)| (*read, *unit))
}

/// `toReceiverSeries`: the receiver sends each as a gauge.
fn file_metric(metric: &mut OtlpMetric, name: &str, unit: &str) {
    metric.name = name.to_string();
    metric.unit = unit.to_string();
    if let OtlpMetricData::Sum { data_points, .. } = &mut metric.data {
        metric.data = OtlpMetricData::Gauge(std::mem::take(data_points));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{NumberDataPoint, NumberValue, OtlpResource, ScopeMetrics};

    fn received(attributes: &[(&str, &str)], metrics: &[&str]) -> ResourceMetrics {
        ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: attributes
                    .iter()
                    .map(|(key, value)| KeyValue {
                        key: (*key).to_string(),
                        value: AnyValue::String((*value).to_string()),
                    })
                    .collect(),
                ..OtlpResource::default()
            }),
            scope_metrics: vec![ScopeMetrics {
                metrics: metrics
                    .iter()
                    .map(|name| OtlpMetric {
                        name: (*name).to_string(),
                        data: OtlpMetricData::Sum {
                            data_points: vec![NumberDataPoint {
                                value: Some(NumberValue::Int(5)),
                                ..NumberDataPoint::default()
                            }],
                            aggregation_temporality: 2,
                            is_monotonic: false,
                        },
                        ..OtlpMetric::default()
                    })
                    .collect(),
                ..ScopeMetrics::default()
            }],
            ..ResourceMetrics::default()
        }
    }

    fn filed(sent: &ResourceMetrics) -> ResourceMetrics {
        let mut read = Cow::Borrowed(sent);
        file_under_read_names(&mut read);
        read.into_owned()
    }

    #[test]
    fn a_pod_s_volume_is_read_by_the_kubelet_receiver_s_names() {
        let read = filed(&received(
            &[
                ("k8s.pod.volume.name", "data"),
                ("k8s.volume.name", "other"),
                ("k8s.pod.volume.type", "persistentVolumeClaim"),
            ],
            &[
                "k8s.pod.volume.capacity",
                "k8s.pod.volume.inode.count",
                "k8s.volume.capacity",
            ],
        ));
        let attributes = super::super::attributes_of(&read);
        assert_eq!(text_label(attributes, "k8s.volume.name"), Some("data"));
        assert_eq!(
            text_label(attributes, "k8s.volume.type"),
            Some("persistentVolumeClaim")
        );
        // The receiver's own capacity is there: the other is dropped.
        let metrics: Vec<(&str, &str, bool)> = read
            .scope_metrics
            .iter()
            .flat_map(|scope| &scope.metrics)
            .map(|metric| {
                (
                    metric.name.as_str(),
                    metric.unit.as_str(),
                    matches!(metric.data, OtlpMetricData::Gauge(_)),
                )
            })
            .collect();
        assert_eq!(
            metrics,
            [
                ("k8s.volume.inodes", "1", true),
                ("k8s.volume.capacity", "", false)
            ]
        );
    }

    #[test]
    fn a_swarm_task_names_its_service_and_its_node() {
        let labels = [
            ("container.label.com.docker.swarm.service.name", "shop_web"),
            ("container.label.com.docker.swarm.node.id", "n1"),
            ("docker.swarm.node.id", "n2"),
        ];
        let mut in_a_swarm = labels.to_vec();
        in_a_swarm.push(("docker.swarm.cluster.name", "prod"));
        let read = filed(&received(&in_a_swarm, &[]));
        let attributes = super::super::attributes_of(&read);
        assert_eq!(
            text_label(attributes, "docker.swarm.service.name"),
            Some("shop_web")
        );
        assert_eq!(text_label(attributes, "docker.swarm.node.id"), Some("n2"));

        // Without a cluster nothing is changed, nor copied.
        let sent = received(&labels, &["container.cpu.utilization"]);
        let mut read = Cow::Borrowed(&sent);
        file_under_read_names(&mut read);
        assert!(matches!(read, Cow::Borrowed(_)));
    }
}
