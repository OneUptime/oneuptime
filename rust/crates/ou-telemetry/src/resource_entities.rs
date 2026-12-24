//! The entities an OpenTelemetry resource names, and what each of them is known by (Node's
//! `TelemetryEntity`): its service, its host, its cluster, a vCenter with the hosts and the
//! virtual machines in it.
//!
//! An identity holds every attribute that tells an entity from another, and none that can
//! change while it stays the same one: a vSphere cluster's name is its own only inside its
//! datacenter, while a guest's node, a virtual machine's host and its name are no part of it.
//! An attribute more or less is another key, so a second Inventory item, and the one whose
//! custom fields people filled in is removed as not seen any more. The Dashboard hashes the
//! same identities (`EntityKey.ts`) to find what an entity sent.

use crate::correlation::{canonicalize_entity_value, entity_key, EntityType};
use crate::otlp_codec::{AnyValue, KeyValue, ScalarEntityKeys};
use ou_config::js::{number_to_string, trim as js_trim};
use std::collections::BTreeMap;

/// The attributes that place a resource in a Kubernetes cluster
/// (`KUBERNETES_IDENTITY_ATTRIBUTE_KEYS`). The `host.name` of such a resource is its pod's or
/// its node's: it names no host.
const KUBERNETES_IDENTITY: [&str; 7] = [
    "k8s.cluster.name",
    "k8s.namespace.name",
    "k8s.node.name",
    "k8s.node.uid",
    "k8s.pod.name",
    "k8s.pod.uid",
    "k8s.deployment.name",
];

/// A virtual machine's instance UUID, and a template's: converting one into the other keeps it.
const VM_ID: &str = "vcenter.vm.id";
const VM_TEMPLATE_ID: &str = "vcenter.vm_template.id";

/// How deep a map in an attribute is read, as rows' attributes are.
const MAX_DEPTH: usize = 8;

/// An entity a resource names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceEntity {
    /// What kind of thing it is.
    pub entity_type: EntityType,
    /// `identifyingAttributes`: what it is known by, without outer white space and in lower
    /// case.
    pub identity: BTreeMap<String, String>,
}

impl ResourceEntity {
    /// Its entity key in `project_id`.
    pub fn key(&self, project_id: &str) -> String {
        entity_key(project_id, self.entity_type, &self.identity)
    }
}

/// A resource's attributes as its entities are read from them (`TelemetryUtil.getAttributes`,
/// `TelemetryEntity.str`): texts without outer white space, numbers and booleans as JavaScript
/// writes them, a map's under dotted keys, and of a key sent twice the last. A list, bytes and
/// a blank text are no value.
pub fn attribute_texts(attributes: &[KeyValue]) -> BTreeMap<String, String> {
    fn read(texts: &mut BTreeMap<String, String>, key: String, value: &AnyValue, depth: usize) {
        if let AnyValue::KvList(entries) = value {
            if depth < MAX_DEPTH {
                for entry in entries {
                    let nested = format!("{key}.{}", entry.key);
                    read(texts, nested, &entry.value, depth + 1);
                }
            }
            return;
        }
        match scalar_text(value) {
            Some(text) => texts.insert(key, text),
            None => texts.remove(&key),
        };
    }
    let mut texts = BTreeMap::new();
    for attribute in attributes {
        read(&mut texts, attribute.key.clone(), &attribute.value, 0);
    }
    texts
}

/// A scalar's text (`TelemetryEntity.str`), without outer white space; none of a blank one.
pub(crate) fn scalar_text(value: &AnyValue) -> Option<String> {
    match value {
        AnyValue::String(text) => Some(js_trim(text))
            .filter(|text| !text.is_empty())
            .map(str::to_string),
        AnyValue::Bool(flag) => Some(flag.to_string()),
        AnyValue::Int(number) => Some(number.to_string()),
        AnyValue::Double(number) => Some(number_to_string(*number)),
        _ => None,
    }
}

/// The entities found so far in the texts of a resource.
struct Entities<'a> {
    texts: &'a BTreeMap<String, String>,
    found: Vec<ResourceEntity>,
}

impl Entities<'_> {
    fn text(&self, key: &str) -> Option<&str> {
        let text = js_trim(self.texts.get(key)?);
        (!text.is_empty()).then_some(text)
    }

    /// The first of `keys` the resource has, else the last.
    fn first_of(&self, keys: [&'static str; 2]) -> &'static str {
        keys.into_iter()
            .find(|key| self.text(key).is_some())
            .unwrap_or(keys[1])
    }

    /// Adds the entity known by all of `needed`, and by those of `known` the resource has; none
    /// when it lacks one of `needed`.
    fn add(&mut self, entity_type: EntityType, known: &[&str], needed: &[&str]) {
        let read = |key: &str| {
            let value = match self.text(key) {
                None if key == VM_ID => self.text(VM_TEMPLATE_ID),
                value => value,
            }?;
            Some((key.to_string(), canonicalize_entity_value(value)))
        };
        let Some(mut identity) = needed
            .iter()
            .map(|key| read(key))
            .collect::<Option<BTreeMap<_, _>>>()
        else {
            return;
        };
        identity.extend(known.iter().filter_map(|key| read(key)));
        self.found.push(ResourceEntity {
            entity_type,
            identity,
        });
    }
}

/// The entities a resource names, by its [`attribute_texts`]: at most one of a kind. The same
/// thing under a changed name or in another place is the same entity; a thing whose identity is
/// not told in full - a vSphere object without its vCenter or its datacenter - is none.
pub fn entities_of_resource(texts: &BTreeMap<String, String>) -> Vec<ResourceEntity> {
    use EntityType as Is;
    const K8S_CLUSTER: &str = "k8s.cluster.name";
    const K8S_NAMESPACE: &str = "k8s.namespace.name";
    const PROXMOX: &str = "proxmox.cluster.name";
    const OPENSTACK: &str = "openstack.cloud.name";
    const VCENTER: &str = "vmware.vcenter.name";
    const DATACENTER: &str = "vcenter.datacenter.name";

    let mut entities = Entities {
        texts,
        found: Vec::new(),
    };
    entities.add(Is::Service, &["service.namespace"], &["service.name"]);
    if KUBERNETES_IDENTITY
        .iter()
        .all(|key| entities.text(key).is_none())
    {
        entities.add(Is::Host, &[], &["host.name"]);
    }

    entities.add(Is::KubernetesCluster, &[], &[K8S_CLUSTER]);
    entities.add(Is::KubernetesNamespace, &[K8S_CLUSTER], &[K8S_NAMESPACE]);
    // A node and a pod go by their names, since what the kubelet reports has no uid of a node;
    // by the uid when that is all there is.
    let node = entities.first_of(["k8s.node.name", "k8s.node.uid"]);
    entities.add(Is::KubernetesNode, &[K8S_CLUSTER], &[node]);
    let pod = entities.first_of(["k8s.pod.name", "k8s.pod.uid"]);
    entities.add(Is::KubernetesPod, &[K8S_CLUSTER, K8S_NAMESPACE], &[pod]);
    entities.add(
        Is::KubernetesDeployment,
        &[K8S_CLUSTER, K8S_NAMESPACE],
        &["k8s.deployment.name"],
    );

    entities.add(Is::ProxmoxCluster, &[], &[PROXMOX]);
    entities.add(Is::ProxmoxNode, &[PROXMOX], &["proxmox.node.name"]);
    // Not by its node: a live migration moves it to another.
    entities.add(Is::ProxmoxGuest, &[PROXMOX], &["proxmox.guest.vmid"]);

    entities.add(Is::OpenStackCloud, &[], &[OPENSTACK]);
    entities.add(
        Is::OpenStackHypervisor,
        &[OPENSTACK],
        &["openstack.hypervisor.name"],
    );
    entities.add(
        Is::OpenStackInstance,
        &[OPENSTACK],
        &["openstack.instance.id"],
    );

    entities.add(Is::CephCluster, &[], &["ceph.cluster.name"]);
    entities.add(Is::StorageArray, &[], &["storage.array.name"]);
    entities.add(Is::XcpNgPool, &[], &["xcp_ng.pool.id"]);
    entities.add(Is::DockerSwarmCluster, &[], &["docker.swarm.cluster.name"]);

    // vCenter keeps the names of clusters, hosts and datastores apart only inside a datacenter,
    // and an instance UUID only inside itself.
    entities.add(Is::VMwareVCenter, &[], &[VCENTER]);
    entities.add(
        Is::VMwareCluster,
        &[],
        &[VCENTER, DATACENTER, "vcenter.cluster.name"],
    );
    entities.add(
        Is::VMwareHost,
        &[],
        &[VCENTER, DATACENTER, "vcenter.host.name"],
    );
    entities.add(Is::VMwareVirtualMachine, &[], &[VCENTER, VM_ID]);
    entities.add(
        Is::VMwareDatastore,
        &[],
        &[VCENTER, DATACENTER, "vcenter.datastore.name"],
    );

    entities.add(Is::Container, &[], &["container.id"]);
    entities.found
}

/// The keys the rows of a resource carry, sorted, and those with a column of their own: every
/// entity it names, by its [`attribute_texts`].
pub fn extract_resource_entity_keys(
    project_id: &str,
    texts: &BTreeMap<String, String>,
) -> (Vec<String>, ScalarEntityKeys) {
    let mut keys = Vec::new();
    let mut scalar = ScalarEntityKeys::default();
    for entity in entities_of_resource(texts) {
        let key = entity.key(project_id);
        let column = match entity.entity_type {
            EntityType::Service => Some(&mut scalar.service_entity_key),
            EntityType::Host => Some(&mut scalar.host_entity_key),
            EntityType::KubernetesPod => Some(&mut scalar.k8s_pod_entity_key),
            EntityType::KubernetesNode => Some(&mut scalar.k8s_node_entity_key),
            EntityType::KubernetesCluster => Some(&mut scalar.k8s_cluster_entity_key),
            EntityType::Container => Some(&mut scalar.container_entity_key),
            _ => None,
        };
        if let Some(column) = column {
            column.clone_from(&key);
        }
        keys.push(key);
    }
    keys.sort_unstable();
    keys.dedup();
    (keys, scalar)
}
