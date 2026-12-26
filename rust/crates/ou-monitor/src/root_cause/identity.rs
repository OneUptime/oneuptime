//! Which thing of a platform a series or a data point is of (`PlatformResourceIdentity.ts`): a
//! pod with its namespace and node, a guest of a Proxmox cluster, an OSD of a Ceph cluster.

use super::Platform;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// Attributes of the resource a data point comes from are stored with this before their name.
const OF_RESOURCE: &str = "resource.";

/// The parts of the name of a resource, by what they are: `pod`, `namespace`, `node`. Two rows
/// with the same parts are of the same resource.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Identity(BTreeMap<&'static str, String>);

/// A part, and the attributes that say it: the first one that has a value does.
type PartOf = (&'static str, &'static [&'static str]);

const KUBERNETES: &[PartOf] = &[
    ("pod", &["resource.k8s.pod.name"]),
    ("namespace", &["resource.k8s.namespace.name"]),
    ("node", &["resource.k8s.node.name"]),
    ("container", &["resource.k8s.container.name"]),
];

/// What a pod belongs to, by its kind. A pod of a deployment also has a replica set: people look
/// for the deployment.
const WORKLOADS: &[(&str, &str)] = &[
    ("resource.k8s.deployment.name", "Deployment"),
    ("resource.k8s.statefulset.name", "StatefulSet"),
    ("resource.k8s.daemonset.name", "DaemonSet"),
    ("resource.k8s.job.name", "Job"),
    ("resource.k8s.cronjob.name", "CronJob"),
    ("resource.k8s.replicaset.name", "ReplicaSet"),
    ("resource.k8s.hpa.name", "HorizontalPodAutoscaler"),
];

const PROXMOX: &[PartOf] = &[
    ("id", &["id"]),
    ("name", &["name"]),
    ("type", &["pve.type"]),
    ("scope", &["pve.scope"]),
    ("node", &["node"]),
];

const OPENSTACK: &[PartOf] = &[
    ("id", &["router_id", "network_id", "uuid", "id"]),
    (
        "name",
        &[
            "name",
            "network_name",
            "tenant",
            "queue",
            "proxy",
            "database",
        ],
    ),
    (
        "host",
        &[
            "hostname",
            "hypervisor_hostname",
            "agent_host",
            "openstack_exporter_host",
        ],
    ),
    ("service", &["service"]),
    ("region", &["openstack.region.name"]),
    ("project", &["tenant_id", "project_id"]),
];

const VMWARE: &[PartOf] = &[
    ("datacenter", &["resource.vcenter.datacenter.name"]),
    ("cluster", &["resource.vcenter.cluster.name"]),
    ("host", &["resource.vcenter.host.name"]),
    (
        "vm",
        &[
            "resource.vcenter.vm.name",
            "resource.vcenter.vm_template.name",
        ],
    ),
    (
        "vm_id",
        &["resource.vcenter.vm.id", "resource.vcenter.vm_template.id"],
    ),
    ("datastore", &["resource.vcenter.datastore.name"]),
    ("pool", &["resource.vcenter.resource_pool.name"]),
    (
        "pool_path",
        &["resource.vcenter.resource_pool.inventory_path"],
    ),
];

const DOCKER_SWARM: &[PartOf] = &[
    ("container", &["resource.container.name"]),
    ("image", &["resource.container.image.name"]),
    ("node", &["resource.docker.swarm.node.name"]),
    ("service", &["resource.docker.swarm.service.name"]),
];

const CEPH: &[PartOf] = &[
    ("daemon", &["ceph_daemon"]),
    ("pool_id", &["pool_id"]),
    ("pool", &["name"]),
    ("host", &["hostname"]),
];

const STORAGE_ARRAY: &[PartOf] = &[
    ("name", &["name"]),
    ("host", &["host"]),
    ("component", &["component_name"]),
    ("component_type", &["component_type"]),
    ("pod", &["local_pod"]),
    ("alert", &["summary"]),
];

const XCP_NG: &[PartOf] = &[
    ("scope", &["xcp_ng.scope"]),
    ("id", &["xcp_ng.id", "uuid", "vdi_uuid", "sr_uuid"]),
    ("host", &["host_name"]),
    ("vm", &["vm_name"]),
    ("sr", &["sr_name"]),
    ("vdi", &["vdi_name"]),
];

fn parts_of(platform: Platform) -> &'static [PartOf] {
    match platform {
        Platform::Kubernetes => KUBERNETES,
        Platform::Proxmox => PROXMOX,
        Platform::OpenStack => OPENSTACK,
        Platform::VMware => VMWARE,
        Platform::DockerSwarm => DOCKER_SWARM,
        Platform::Ceph => CEPH,
        Platform::StorageArray => STORAGE_ARRAY,
        Platform::XcpNg => XCP_NG,
    }
}

/// The attributes the resources of a platform are named by.
pub(super) fn attributes_of(platform: Platform) -> Vec<&'static str> {
    let named = parts_of(platform).iter();
    let named = named.flat_map(|(_, attributes)| attributes.iter().copied());
    let workloads = WORKLOADS.iter().map(|(attribute, _)| *attribute);
    let is_kubernetes = platform == Platform::Kubernetes;
    named.chain(workloads.filter(|_| is_kubernetes)).collect()
}

/// An attribute as text; a number, like the `pool_id` of Ceph, as it is written.
fn text_of(attributes: &Map<String, Value>, name: &str) -> Option<String> {
    match attributes.get(name)? {
        Value::String(text) => Some(text.clone()).filter(|text| !text.is_empty()),
        Value::Number(number) => number.as_f64().map(crate::criteria::js_number),
        _ => None,
    }
}

/// An attribute under either of its spellings: the labels of a series are what somebody chose to
/// group by, `k8s.node.name` or `resource.k8s.node.name`.
fn text_of_either(attributes: &Map<String, Value>, name: &str) -> Option<String> {
    text_of(attributes, name).or_else(|| match name.strip_prefix(OF_RESOURCE) {
        Some(bare) => text_of(attributes, bare),
        None => text_of(attributes, &format!("{OF_RESOURCE}{name}")),
    })
}

impl Identity {
    /// The resource the attributes are of.
    pub(super) fn read(platform: Platform, attributes: &Map<String, Value>) -> Self {
        let mut parts = BTreeMap::new();
        for (part, names) in parts_of(platform) {
            let mut names = names.iter();
            if let Some(value) = names.find_map(|name| text_of_either(attributes, name)) {
                parts.insert(*part, value);
            }
        }
        if platform == Platform::Kubernetes {
            let mut workloads = WORKLOADS.iter();
            let workload =
                workloads.find_map(|(name, kind)| Some((*kind, text_of_either(attributes, name)?)));
            if let Some((kind, name)) = workload {
                parts.insert("workload_kind", kind.to_string());
                parts.insert("workload", name);
            }
        }
        // A worker of OpenStack is its host and its binary: its id is another one after every
        // restart.
        let is_worker = platform == Platform::OpenStack && parts.contains_key("service");
        if is_worker
            && !["router_id", "network_id"]
                .iter()
                .any(|name| text_of_either(attributes, name).is_some())
        {
            parts.remove("id");
        }
        Self(parts)
    }

    pub(super) fn get(&self, part: &str) -> Option<&str> {
        self.0.get(part).map(String::as_str)
    }

    pub(super) fn has(&self, part: &str) -> bool {
        self.0.contains_key(part)
    }

    /// The parts of the name of a series that are the same for all of its data points, so that
    /// one of them can say them: a pod runs on one node, but the pods of a node are many.
    fn told_by_its_data(&self, platform: Platform) -> &'static [&'static str] {
        let has = |parts: &[&str]| parts.iter().any(|part| self.has(part));
        match platform {
            Platform::Kubernetes if has(&["pod"]) => {
                &["namespace", "node", "workload_kind", "workload"]
            }
            Platform::Kubernetes if has(&["workload"]) && !has(&["container"]) => &["namespace"],
            Platform::Proxmox if has(&["id"]) => &["name", "type", "scope", "node"],
            Platform::OpenStack => &["id", "name", "host", "service", "region", "project"],
            Platform::VMware if has(&["vm", "vm_id"]) => &[
                "datacenter",
                "cluster",
                "host",
                "vm",
                "vm_id",
                "pool",
                "pool_path",
            ],
            Platform::VMware if has(&["pool", "pool_path"]) => {
                &["datacenter", "cluster", "pool", "pool_path"]
            }
            Platform::VMware if has(&["host"]) => &["datacenter", "cluster"],
            Platform::VMware if has(&["datastore", "cluster"]) => &["datacenter"],
            Platform::DockerSwarm if has(&["container"]) => &["image", "node", "service"],
            Platform::Ceph if has(&["daemon", "pool_id"]) => &["pool", "host"],
            Platform::StorageArray if has(&["component"]) => &["component_type"],
            Platform::XcpNg if has(&["id"]) => &["scope", "host", "vm", "sr", "vdi"],
            _ => &[],
        }
    }

    /// The name of a series with what its labels leave out, from one of its own data points. One
    /// that contradicts the labels is not of the series.
    pub(super) fn completed_by(mut self, platform: Platform, data_point: &Self) -> Self {
        let agrees = |(part, value): (&&'static str, &String)| {
            data_point.get(part).is_none_or(|other| other == value)
        };
        if self.0.iter().all(agrees) {
            for part in self.told_by_its_data(platform) {
                if let (false, Some(value)) = (self.has(part), data_point.get(part)) {
                    self.0.insert(part, value.to_string());
                }
            }
        }
        self
    }
}
