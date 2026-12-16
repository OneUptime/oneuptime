//! OpenTelemetry Entity Registry reconciliation (`EntityRegistry.ts`,
//! `EntityRelationship.ts`, and `InventoryLastSeen.ts`).
//!
//! Extracts promoted entities from OTLP resource attributes using Node's exact
//! lowercase `EntityType` spellings and 16-hex SHA-256 `entityKey` hashes
//! (`correlation::entity_key`), upserts them into PostgreSQL `"InventoryItem"`
//! (`source = 'discovered'`), and derives co-occurrence topology edges into
//! `"InventoryItemRelationship"` (`runs-on`, `hosted-on`, `member-of`, `part-of`).

use crate::correlation::{entity_key, EntityType};
use crate::otlp_codec::KeyValue;
use crate::service_resolution::{
    extract_oneuptime_label_names, not_a_host_reason, SERVICE_ENTITY_TYPE,
};
use chrono::{DateTime, Datelike, TimeZone, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

/// Per-entity-type registry caps (`EntityRegistry.DEFAULT_ENTITY_BUDGET`).
pub fn entity_budget(entity_type: EntityType) -> i64 {
    match entity_type {
        EntityType::Service
        | EntityType::Host
        | EntityType::KubernetesCluster
        | EntityType::ProxmoxCluster
        | EntityType::OpenStackCloud
        | EntityType::CephCluster
        | EntityType::StorageArray
        | EntityType::XcpNgPool
        | EntityType::VMwareVCenter
        | EntityType::VMwareVirtualMachine => 10_000,
        EntityType::KubernetesNode
        | EntityType::KubernetesNamespace
        | EntityType::ProxmoxNode
        | EntityType::OpenStackHypervisor
        | EntityType::VMwareCluster => 1_000,
        EntityType::VMwareHost | EntityType::VMwareDatastore => 2_000,
        _ => 5_000,
    }
}

/// Returns `true` when an entity type is membership-only (`EntityRegistry.MEMBERSHIP_ONLY_TYPES`):
/// stamped into signal `entityKeys`, never promoted to an `"InventoryItem"` row.
pub fn is_membership_only(entity_type: EntityType) -> bool {
    matches!(
        entity_type,
        EntityType::Container
            | EntityType::DatabaseServer
            | EntityType::MessageQueue
            | EntityType::OpenStackResource
    )
}

/// Co-occurrence relationship type implied by `(from_type, to_type)`
/// (`Common/Utils/Telemetry/EntityRelationship.ts::inferRelationshipType`).
pub fn infer_relationship_type(from: EntityType, to: EntityType) -> Option<&'static str> {
    match (from, to) {
        (EntityType::Service, EntityType::Host) => Some("hosted-on"),
        (EntityType::Service, EntityType::OpenStackInstance) => Some("hosted-on"),
        (EntityType::Service, EntityType::OpenStackHypervisor) => Some("hosted-on"),
        (EntityType::Service, EntityType::KubernetesPod) => Some("runs-on"),
        (EntityType::Container, EntityType::KubernetesPod) => Some("part-of"),
        (EntityType::Container, EntityType::Host) => Some("part-of"),
        (EntityType::KubernetesPod, EntityType::KubernetesNode) => Some("runs-on"),
        (EntityType::KubernetesPod, EntityType::KubernetesNamespace) => Some("member-of"),
        (EntityType::KubernetesPod, EntityType::KubernetesCluster) => Some("member-of"),
        (EntityType::KubernetesPod, EntityType::KubernetesDeployment) => Some("part-of"),
        (EntityType::KubernetesNode, EntityType::KubernetesCluster) => Some("member-of"),
        (EntityType::KubernetesNamespace, EntityType::KubernetesCluster) => Some("member-of"),
        (EntityType::KubernetesDeployment, EntityType::KubernetesNamespace) => Some("member-of"),
        (EntityType::KubernetesDeployment, EntityType::KubernetesCluster) => Some("member-of"),
        (EntityType::ProxmoxNode, EntityType::ProxmoxCluster) => Some("member-of"),
        (EntityType::OpenStackHypervisor, EntityType::OpenStackCloud) => Some("member-of"),
        (EntityType::ProxmoxGuest, EntityType::ProxmoxNode) => Some("runs-on"),
        (EntityType::OpenStackInstance, EntityType::OpenStackHypervisor) => Some("runs-on"),
        (EntityType::ProxmoxGuest, EntityType::ProxmoxCluster) => Some("member-of"),
        (EntityType::OpenStackInstance, EntityType::OpenStackCloud) => Some("member-of"),
        (EntityType::VMwareCluster, EntityType::VMwareVCenter) => Some("member-of"),
        (EntityType::VMwareHost, EntityType::VMwareVCenter) => Some("member-of"),
        (EntityType::VMwareHost, EntityType::VMwareCluster) => Some("member-of"),
        (EntityType::VMwareVirtualMachine, EntityType::VMwareHost) => Some("runs-on"),
        (EntityType::VMwareVirtualMachine, EntityType::VMwareVCenter) => Some("member-of"),
        (EntityType::VMwareDatastore, EntityType::VMwareVCenter) => Some("member-of"),
        (EntityType::DockerSwarmNode, EntityType::DockerSwarmCluster) => Some("member-of"),
        (EntityType::DockerSwarmService, EntityType::DockerSwarmCluster) => Some("member-of"),
        _ => None,
    }
}

/// Extracted entity ready for `"InventoryItem"` promotion or link-only topology edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedRegistryEntity {
    /// Lowercase OTel `EntityType`.
    pub entity_type: EntityType,
    /// Exact 16-hex SHA-256 canonical entity key.
    pub entity_key: String,
    /// Display name clamped to 100 chars.
    pub display_name: String,
    /// Identifying attributes JSON map.
    pub identifying_attributes: BTreeMap<String, String>,
    /// Descriptive attributes JSON map.
    pub descriptive_attributes: BTreeMap<String, String>,
    /// Optional linked typed table name (`"Service"`, `"Host"`, `"KubernetesCluster"`, etc.).
    pub resource_type: Option<&'static str>,
    /// Optional linked typed table row UUID.
    pub resource_id: Option<String>,
    /// True when the resource only names this entity (e.g. an app's `host.name`) and
    /// should NOT create/refresh an `"InventoryItem"`, only link to an already-registered row.
    pub link_only: bool,
}

/// Directed co-occurrence edge between two promoted entities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoOccurrenceEdge {
    /// Source entity key.
    pub from_entity_key: String,
    /// Target entity key.
    pub to_entity_key: String,
    /// Relationship type (`hosted-on`, `runs-on`, `member-of`, `part-of`).
    pub relationship_type: &'static str,
}

/// Truncates a timestamp to UTC midnight (`YYYY-MM-DDT00:00:00Z`) matching `InventoryLastSeen.ts`.
pub fn coarse_last_seen_day(ts: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(ts.year(), ts.month(), ts.day(), 0, 0, 0)
        .single()
        .unwrap_or(ts)
}

fn non_empty_attr<'a>(attrs: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    attrs
        .get(key)
        .map(String::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn clamp_display(s: &str) -> String {
    s.trim().chars().take(100).collect()
}

fn clamp_desc(s: &str) -> String {
    s.trim().chars().take(500).collect()
}

/// Extracts all registry-eligible entities from resource attributes and resolved resource stamps.
pub fn extract_registry_entities(
    project_id: &str,
    resource_attrs: &BTreeMap<String, String>,
    raw_attributes: &[KeyValue],
    primary_entity_type: &str,
    primary_entity_id: &str,
    resource_stamps: &BTreeMap<String, String>,
) -> Vec<ExtractedRegistryEntity> {
    let mut out = Vec::new();
    let mut seen: HashSet<(EntityType, String)> = HashSet::new();

    let mut push = |entity: ExtractedRegistryEntity| {
        if is_membership_only(entity.entity_type) {
            return;
        }
        if seen.insert((entity.entity_type, entity.entity_key.clone())) {
            out.push(entity);
        }
    };

    // 1. Service (`service`)
    if let Some(svc_name) = non_empty_attr(resource_attrs, "service.name") {
        let mut id = BTreeMap::new();
        id.insert("service.name".to_string(), svc_name.to_string());
        if let Some(ns) = non_empty_attr(resource_attrs, "service.namespace") {
            id.insert("service.namespace".to_string(), ns.to_string());
        }
        let mut desc = BTreeMap::new();
        for key in [
            "service.version",
            "deployment.environment.name",
            "deployment.environment",
            "telemetry.sdk.language",
            "telemetry.sdk.name",
        ] {
            if let Some(val) = non_empty_attr(resource_attrs, key) {
                desc.insert(key.to_string(), clamp_desc(val));
            }
        }
        let svc_id = resource_stamps
            .get("oneuptime.service.id")
            .cloned()
            .or_else(|| {
                (primary_entity_type == SERVICE_ENTITY_TYPE
                    && Uuid::parse_str(primary_entity_id).is_ok())
                .then(|| primary_entity_id.to_string())
            });
        push(ExtractedRegistryEntity {
            entity_type: EntityType::Service,
            entity_key: entity_key(project_id, EntityType::Service, &id),
            display_name: clamp_display(svc_name),
            identifying_attributes: id,
            descriptive_attributes: desc,
            resource_type: svc_id.as_ref().map(|_| "Service"),
            resource_id: svc_id,
            link_only: false,
        });
    }

    // 2. Host (`host`): link_only when `not_a_host_reason` fires (apps/pods never mint phantom Host rows).
    if let Some(host_name) = non_empty_attr(resource_attrs, "host.name") {
        let mut id = BTreeMap::new();
        id.insert("host.name".to_string(), host_name.to_string());
        let mut desc = BTreeMap::new();
        for key in [
            "os.type",
            "os.description",
            "os.version",
            "host.arch",
            "host.type",
            "cloud.provider",
            "cloud.region",
        ] {
            if let Some(val) = non_empty_attr(resource_attrs, key) {
                desc.insert(key.to_string(), clamp_desc(val));
            }
        }
        let host_disqualified = not_a_host_reason(raw_attributes).is_some();
        let host_id = (!host_disqualified)
            .then(|| resource_stamps.get("oneuptime.host.id").cloned())
            .flatten();
        push(ExtractedRegistryEntity {
            entity_type: EntityType::Host,
            entity_key: entity_key(project_id, EntityType::Host, &id),
            display_name: clamp_display(host_name),
            identifying_attributes: id,
            descriptive_attributes: desc,
            resource_type: host_id.as_ref().map(|_| "Host"),
            resource_id: host_id,
            link_only: host_disqualified,
        });
    }

    // 3. Kubernetes Cluster / Node / Namespace / Pod / Deployment
    let k8s_cluster = non_empty_attr(resource_attrs, "k8s.cluster.name");
    let k8s_ns = non_empty_attr(resource_attrs, "k8s.namespace.name");

    if let Some(cluster) = k8s_cluster {
        let mut id = BTreeMap::new();
        id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        let cluster_id = resource_stamps
            .get("oneuptime.kubernetes.cluster.id")
            .cloned();
        push(ExtractedRegistryEntity {
            entity_type: EntityType::KubernetesCluster,
            entity_key: entity_key(project_id, EntityType::KubernetesCluster, &id),
            display_name: clamp_display(cluster),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: cluster_id.as_ref().map(|_| "KubernetesCluster"),
            resource_id: cluster_id,
            link_only: false,
        });
    }

    if let Some(node) = non_empty_attr(resource_attrs, "k8s.node.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("k8s.node.name".to_string(), node.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::KubernetesNode,
            entity_key: entity_key(project_id, EntityType::KubernetesNode, &id),
            display_name: clamp_display(node),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    if let Some(ns) = k8s_ns {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("k8s.namespace.name".to_string(), ns.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::KubernetesNamespace,
            entity_key: entity_key(project_id, EntityType::KubernetesNamespace, &id),
            display_name: clamp_display(ns),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    if let Some(pod) = non_empty_attr(resource_attrs, "k8s.pod.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(ns) = k8s_ns {
            id.insert("k8s.namespace.name".to_string(), ns.to_string());
        }
        id.insert("k8s.pod.name".to_string(), pod.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::KubernetesPod,
            entity_key: entity_key(project_id, EntityType::KubernetesPod, &id),
            display_name: clamp_display(pod),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    if let Some(dep) = non_empty_attr(resource_attrs, "k8s.deployment.name") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = k8s_cluster {
            id.insert("k8s.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(ns) = k8s_ns {
            id.insert("k8s.namespace.name".to_string(), ns.to_string());
        }
        id.insert("k8s.deployment.name".to_string(), dep.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::KubernetesDeployment,
            entity_key: entity_key(project_id, EntityType::KubernetesDeployment, &id),
            display_name: clamp_display(dep),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    // 4. Proxmox VE
    let proxmox_cluster = non_empty_attr(resource_attrs, "proxmox.cluster.name");
    if let Some(cluster) = proxmox_cluster {
        let mut id = BTreeMap::new();
        id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::ProxmoxCluster,
            entity_key: entity_key(project_id, EntityType::ProxmoxCluster, &id),
            display_name: clamp_display(cluster),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    let proxmox_node = non_empty_attr(resource_attrs, "proxmox.node.name");
    if let Some(node) = proxmox_node {
        let mut id = BTreeMap::new();
        if let Some(cluster) = proxmox_cluster {
            id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("proxmox.node.name".to_string(), node.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::ProxmoxNode,
            entity_key: entity_key(project_id, EntityType::ProxmoxNode, &id),
            display_name: clamp_display(node),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(vmid) = non_empty_attr(resource_attrs, "proxmox.guest.vmid") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = proxmox_cluster {
            id.insert("proxmox.cluster.name".to_string(), cluster.to_string());
        }
        if let Some(node) = proxmox_node {
            id.insert("proxmox.node.name".to_string(), node.to_string());
        }
        id.insert("proxmox.guest.vmid".to_string(), vmid.to_string());
        let display = non_empty_attr(resource_attrs, "proxmox.guest.name").unwrap_or(vmid);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::ProxmoxGuest,
            entity_key: entity_key(project_id, EntityType::ProxmoxGuest, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    // 5. VMware vSphere
    let vcenter = non_empty_attr(resource_attrs, "vmware.vcenter.name");
    if let Some(vc) = vcenter {
        let mut id = BTreeMap::new();
        id.insert("vmware.vcenter.name".to_string(), vc.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::VMwareVCenter,
            entity_key: entity_key(project_id, EntityType::VMwareVCenter, &id),
            display_name: clamp_display(vc),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(vc_cluster) = non_empty_attr(resource_attrs, "vcenter.cluster.name") {
        let mut id = BTreeMap::new();
        if let Some(vc) = vcenter {
            id.insert("vmware.vcenter.name".to_string(), vc.to_string());
        }
        id.insert("vcenter.cluster.name".to_string(), vc_cluster.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::VMwareCluster,
            entity_key: entity_key(project_id, EntityType::VMwareCluster, &id),
            display_name: clamp_display(vc_cluster),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(vc_host) = non_empty_attr(resource_attrs, "vcenter.host.name") {
        let mut id = BTreeMap::new();
        if let Some(vc) = vcenter {
            id.insert("vmware.vcenter.name".to_string(), vc.to_string());
        }
        id.insert("vcenter.host.name".to_string(), vc_host.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::VMwareHost,
            entity_key: entity_key(project_id, EntityType::VMwareHost, &id),
            display_name: clamp_display(vc_host),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(vc_vm) = non_empty_attr(resource_attrs, "vcenter.vm.id")
        .or_else(|| non_empty_attr(resource_attrs, "vcenter.vm_template.id"))
    {
        let mut id = BTreeMap::new();
        if let Some(vc) = vcenter {
            id.insert("vmware.vcenter.name".to_string(), vc.to_string());
        }
        id.insert("vcenter.vm.id".to_string(), vc_vm.to_string());
        let display = non_empty_attr(resource_attrs, "vcenter.vm.name").unwrap_or(vc_vm);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::VMwareVirtualMachine,
            entity_key: entity_key(project_id, EntityType::VMwareVirtualMachine, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(vc_ds) = non_empty_attr(resource_attrs, "vcenter.datastore.name") {
        let mut id = BTreeMap::new();
        if let Some(vc) = vcenter {
            id.insert("vmware.vcenter.name".to_string(), vc.to_string());
        }
        id.insert("vcenter.datastore.name".to_string(), vc_ds.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::VMwareDatastore,
            entity_key: entity_key(project_id, EntityType::VMwareDatastore, &id),
            display_name: clamp_display(vc_ds),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    // 6. OpenStack
    let os_cloud = non_empty_attr(resource_attrs, "openstack.cloud.name");
    if let Some(cloud) = os_cloud {
        let mut id = BTreeMap::new();
        id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::OpenStackCloud,
            entity_key: entity_key(project_id, EntityType::OpenStackCloud, &id),
            display_name: clamp_display(cloud),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(hv) = non_empty_attr(resource_attrs, "openstack.hypervisor.hostname") {
        let mut id = BTreeMap::new();
        if let Some(cloud) = os_cloud {
            id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        }
        id.insert("openstack.hypervisor.hostname".to_string(), hv.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::OpenStackHypervisor,
            entity_key: entity_key(project_id, EntityType::OpenStackHypervisor, &id),
            display_name: clamp_display(hv),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(inst) = non_empty_attr(resource_attrs, "openstack.instance.id") {
        let mut id = BTreeMap::new();
        if let Some(cloud) = os_cloud {
            id.insert("openstack.cloud.name".to_string(), cloud.to_string());
        }
        id.insert("openstack.instance.id".to_string(), inst.to_string());
        let display = non_empty_attr(resource_attrs, "openstack.instance.name").unwrap_or(inst);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::OpenStackInstance,
            entity_key: entity_key(project_id, EntityType::OpenStackInstance, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    // 7. Ceph, Storage Array, XCP-ng, Docker Swarm
    if let Some(ceph) = non_empty_attr(resource_attrs, "ceph.cluster.name") {
        let mut id = BTreeMap::new();
        id.insert("ceph.cluster.name".to_string(), ceph.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::CephCluster,
            entity_key: entity_key(project_id, EntityType::CephCluster, &id),
            display_name: clamp_display(ceph),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(arr) = non_empty_attr(resource_attrs, "storage.array.name") {
        let mut id = BTreeMap::new();
        id.insert("storage.array.name".to_string(), arr.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::StorageArray,
            entity_key: entity_key(project_id, EntityType::StorageArray, &id),
            display_name: clamp_display(arr),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(pool) = non_empty_attr(resource_attrs, "xcp_ng.pool.id") {
        let mut id = BTreeMap::new();
        id.insert("xcp_ng.pool.id".to_string(), pool.to_string());
        let display = non_empty_attr(resource_attrs, "xcp_ng.pool.name").unwrap_or(pool);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::XcpNgPool,
            entity_key: entity_key(project_id, EntityType::XcpNgPool, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    let swarm = non_empty_attr(resource_attrs, "docker.swarm.cluster.name");
    if let Some(cluster) = swarm {
        let mut id = BTreeMap::new();
        id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        push(ExtractedRegistryEntity {
            entity_type: EntityType::DockerSwarmCluster,
            entity_key: entity_key(project_id, EntityType::DockerSwarmCluster, &id),
            display_name: clamp_display(cluster),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(node_id) = non_empty_attr(resource_attrs, "docker.swarm.node.id") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = swarm {
            id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("docker.swarm.node.id".to_string(), node_id.to_string());
        let display =
            non_empty_attr(resource_attrs, "docker.swarm.node.hostname").unwrap_or(node_id);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::DockerSwarmNode,
            entity_key: entity_key(project_id, EntityType::DockerSwarmNode, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }
    if let Some(svc_id) = non_empty_attr(resource_attrs, "docker.swarm.service.id") {
        let mut id = BTreeMap::new();
        if let Some(cluster) = swarm {
            id.insert("docker.swarm.cluster.name".to_string(), cluster.to_string());
        }
        id.insert("docker.swarm.service.id".to_string(), svc_id.to_string());
        let display = non_empty_attr(resource_attrs, "docker.swarm.service.name").unwrap_or(svc_id);
        push(ExtractedRegistryEntity {
            entity_type: EntityType::DockerSwarmService,
            entity_key: entity_key(project_id, EntityType::DockerSwarmService, &id),
            display_name: clamp_display(display),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
            resource_type: None,
            resource_id: None,
            link_only: false,
        });
    }

    out
}

/// Derives deduplicated directed co-occurrence edges among a resource's promoted & linked entities.
pub fn derive_cooccurrence_edges(entities: &[ExtractedRegistryEntity]) -> Vec<CoOccurrenceEdge> {
    let mut edges = Vec::new();
    let mut seen: HashSet<(String, String, &'static str)> = HashSet::new();
    for (i, from) in entities.iter().enumerate() {
        for (j, to) in entities.iter().enumerate() {
            if i == j || from.entity_key == to.entity_key {
                continue;
            }
            let Some(rel_type) = infer_relationship_type(from.entity_type, to.entity_type) else {
                continue;
            };
            if seen.insert((from.entity_key.clone(), to.entity_key.clone(), rel_type)) {
                edges.push(CoOccurrenceEdge {
                    from_entity_key: from.entity_key.clone(),
                    to_entity_key: to.entity_key.clone(),
                    relationship_type: rel_type,
                });
            }
        }
    }
    edges
}

fn btree_to_json(map: &BTreeMap<String, String>) -> Value {
    let mut obj = Map::with_capacity(map.len());
    for (k, v) in map {
        obj.insert(k.clone(), Value::String(v.clone()));
    }
    Value::Object(obj)
}

/// Best-effort upserts promoted entities into `"InventoryItem"` and co-occurrence edges
/// into `"InventoryItemRelationship"` (`EntityRegistry.reconcileEntityRegistryThrottled`).
pub async fn reconcile_entities_in_pg(
    pool: &PgPool,
    project_id: &str,
    entities: &[ExtractedRegistryEntity],
    raw_attributes: &[KeyValue],
    now: DateTime<Utc>,
) {
    if entities.is_empty() || Uuid::parse_str(project_id).is_err() {
        return;
    }

    let coarse_day = coarse_last_seen_day(now);
    let label_names = extract_oneuptime_label_names(raw_attributes);
    let labels_json: Option<Value> = (!label_names.is_empty())
        .then(|| Value::Array(label_names.into_iter().map(Value::String).collect()));

    let promoted: Vec<&ExtractedRegistryEntity> =
        entities.iter().filter(|e| !e.link_only).collect();
    let link_only: Vec<&ExtractedRegistryEntity> =
        entities.iter().filter(|e| e.link_only).collect();

    // 1. Upsert promoted entities (`source = 'discovered'`), respecting per-type budget for brand-new inserts.
    for entity in &promoted {
        let et = entity.entity_type.as_str();
        let ident_json = btree_to_json(&entity.identifying_attributes);
        let desc_json = (!entity.descriptive_attributes.is_empty())
            .then(|| btree_to_json(&entity.descriptive_attributes));

        let updated = sqlx::query(
            r#"UPDATE "InventoryItem"
               SET "displayName" = COALESCE(NULLIF($4, ''), "displayName"),
                   "identifyingAttributes" = COALESCE("identifyingAttributes", '{}'::jsonb) || $5::jsonb,
                   "descriptiveAttributes" = CASE
                       WHEN $6::jsonb IS NOT NULL
                       THEN COALESCE("descriptiveAttributes", '{}'::jsonb) || $6::jsonb
                       ELSE "descriptiveAttributes"
                   END,
                   "resourceType" = COALESCE($7, "resourceType"),
                   "resourceId" = COALESCE($8::uuid, "resourceId"),
                   "labels" = COALESCE($9::jsonb, "labels"),
                   "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $10), $10),
                   "coarseLastSeenAt" = GREATEST(COALESCE("coarseLastSeenAt", $11), $11),
                   "updatedAt" = $10
               WHERE "projectId" = $1::uuid
                 AND "entityType" = $2
                 AND "entityKey" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(et)
        .bind(&entity.entity_key)
        .bind(&entity.display_name)
        .bind(&ident_json)
        .bind(&desc_json)
        .bind(entity.resource_type)
        .bind(entity.resource_id.as_deref())
        .bind(&labels_json)
        .bind(now)
        .bind(coarse_day)
        .execute(pool)
        .await;

        match updated {
            Ok(done) if done.rows_affected() > 0 => continue,
            Ok(_) => {}
            Err(err) => {
                tracing::debug!(project_id, entity_type = et, error = %err, "InventoryItem update failed");
                continue;
            }
        }

        // Enforce per-(project, entityType) budget before inserting a new discovered row.
        let budget = entity_budget(entity.entity_type);
        let current_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)::bigint
               FROM "InventoryItem"
               WHERE "projectId" = $1::uuid
                 AND "entityType" = $2
                 AND "source" = 'discovered'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(et)
        .fetch_one(pool)
        .await
        .unwrap_or(0);
        if current_count >= budget {
            continue;
        }

        let _ = sqlx::query(
            r#"INSERT INTO "InventoryItem" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "entityType", "entityKey", "displayName",
                   "identifyingAttributes", "descriptiveAttributes",
                   "resourceType", "resourceId", "labels",
                   "source", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
                   "isArchived", "createdByActorType"
               ) VALUES (
                   $1, $11, $11, 1, $2::uuid,
                   $3, $4, $5,
                   $6::jsonb, $7::jsonb,
                   $8, $9::uuid, $10::jsonb,
                   'discovered', $11, $11, $12,
                   FALSE, 'System'
               )
               ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
               SET "displayName" = COALESCE(NULLIF(EXCLUDED."displayName", ''), "InventoryItem"."displayName"),
                   "resourceType" = COALESCE(EXCLUDED."resourceType", "InventoryItem"."resourceType"),
                   "resourceId" = COALESCE(EXCLUDED."resourceId", "InventoryItem"."resourceId"),
                   "lastSeenAt" = GREATEST(COALESCE("InventoryItem"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
                   "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItem"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                   "deletedAt" = NULL,
                   "updatedAt" = EXCLUDED."updatedAt""#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(et)
        .bind(&entity.entity_key)
        .bind(&entity.display_name)
        .bind(&ident_json)
        .bind(&desc_json)
        .bind(entity.resource_type)
        .bind(entity.resource_id.as_deref())
        .bind(&labels_json)
        .bind(now)
        .bind(coarse_day)
        .execute(pool)
        .await;
    }

    // 2. Resolve which link-only entities already exist in `"InventoryItem"`.
    let mut active_for_edges: Vec<ExtractedRegistryEntity> =
        promoted.into_iter().cloned().collect();
    if !link_only.is_empty() {
        let keys: Vec<String> = link_only.iter().map(|e| e.entity_key.clone()).collect();
        let existing: Vec<(String, String)> = sqlx::query_as(
            r#"SELECT "entityType", "entityKey"
               FROM "InventoryItem"
               WHERE "projectId" = $1::uuid
                 AND "entityKey" = ANY($2::text[])
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&keys)
        .fetch_all(pool)
        .await
        .unwrap_or_default();
        let registered: HashSet<(String, String)> = existing.into_iter().collect();
        for e in link_only {
            if registered.contains(&(e.entity_type.as_str().to_string(), e.entity_key.clone())) {
                active_for_edges.push(e.clone());
            }
        }
    }

    // 3. Upsert co-occurrence topology edges.
    let edges = derive_cooccurrence_edges(&active_for_edges);
    for edge in edges {
        let _ = sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "fromEntityKey", "toEntityKey", "relationshipType",
                   "source", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
                   "createdByActorType"
               ) VALUES (
                   $1, $6, $6, 1, $2::uuid,
                   $3, $4, $5,
                   'discovered', $6, $6, $7,
                   'System'
               )
               ON CONFLICT ("projectId", "fromEntityKey", "toEntityKey", "relationshipType") DO UPDATE
               SET "lastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
                   "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                   "deletedAt" = NULL,
                   "updatedAt" = EXCLUDED."updatedAt""#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(&edge.from_entity_key)
        .bind(&edge.to_entity_key)
        .bind(edge.relationship_type)
        .bind(now)
        .bind(coarse_day)
        .execute(pool)
        .await;
    }
}
