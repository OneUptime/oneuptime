//! OpenTelemetry Entity Registry reconciliation (`EntityRegistry.ts`,
//! `EntityRelationship.ts`, and `InventoryLastSeen.ts`).
//!
//! Extracts promoted entities from OTLP resource attributes using Node's exact
//! lowercase `EntityType` spellings and 16-hex SHA-256 `entityKey` hashes
//! (`correlation::entity_key`), upserts them into PostgreSQL `"InventoryItem"`
//! (`source = 'discovered'`), and derives co-occurrence topology edges into
//! `"InventoryItemRelationship"` (`runs-on`, `hosted-on`, `member-of`, `part-of`).

use crate::correlation::{entity_key, EntityType};
use crate::otlp_codec::{AnyValue, KeyValue};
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

/// `MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH`: the longest descriptive value kept, in UTF-16
/// units; a joined `host.ip` or `host.mac` list has its own cap.
pub const MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH: usize = 256;

/// `MAX_INVENTORY_HOST_IP_ADDRESS_COUNT`: the most addresses a joined list keeps.
pub const MAX_INVENTORY_HOST_IP_ADDRESS_COUNT: usize = 32;

/// `MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH`: the longest a joined list is.
pub const MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH: usize = 512;

/// `descriptiveAttributeKeysByType`: what Inventory keeps of each kind beside its identity,
/// last writer wins and never pruned - a host's is the catalogue of what its Attributes card
/// and a CMDB export show; a platform's own name keeps the platform's spelling of it.
pub fn descriptive_keys(entity_type: EntityType) -> &'static [&'static str] {
    match entity_type {
        EntityType::Host => &[
            "os.type",
            "os.name",
            "os.description",
            "os.version",
            "host.arch",
            "host.id",
            "host.ip",
            "host.mac",
            "host.serial_number",
            "device.manufacturer",
            "device.model.name",
            "device.firmware.version",
            "device.type",
            "device.location",
            "cloud.provider",
            "cloud.region",
            "cloud.availability_zone",
            "android.os.security_patch",
            "oneuptime.agent.permissions.missing",
        ],
        EntityType::Service => &[
            "telemetry.sdk.language",
            "telemetry.sdk.name",
            "telemetry.sdk.version",
        ],
        EntityType::KubernetesNode => &[
            "k8s.node.name",
            "k8s.node.uid",
            "node.kubernetes.io/instance-type",
        ],
        EntityType::KubernetesPod => &["k8s.pod.name", "k8s.pod.uid"],
        EntityType::Container => &[
            "container.image.name",
            "container.image.tag",
            "container.image.tags",
        ],
        EntityType::ProxmoxCluster => &["proxmox.cluster.name"],
        EntityType::ProxmoxNode => &["proxmox.node.name"],
        EntityType::ProxmoxGuest => &["proxmox.guest.name", "proxmox.guest.type"],
        EntityType::OpenStackCloud => &["openstack.cloud.name"],
        EntityType::OpenStackHypervisor => &["openstack.hypervisor.name"],
        // Where an instance runs is no part of what it is: a live migration moves it.
        EntityType::OpenStackInstance => &[
            "openstack.instance.name",
            "openstack.instance.flavor",
            "openstack.hypervisor.name",
        ],
        EntityType::CephCluster => &["ceph.cluster.name", "ceph.cluster.fsid"],
        EntityType::StorageArray => &["storage.array.name", "storage.system"],
        EntityType::XcpNgPool => &["xcp_ng.pool.name", "xen_orchestra.name"],
        EntityType::DockerSwarmCluster => &["docker.swarm.cluster.name"],
        EntityType::VMwareVCenter => &["vmware.vcenter.name"],
        EntityType::VMwareCluster => &["vcenter.cluster.name"],
        EntityType::VMwareHost => &["vcenter.host.name", "vcenter.cluster.name"],
        EntityType::VMwareVirtualMachine => &[
            "vcenter.vm.name",
            "vcenter.vm_template.name",
            "vcenter.host.name",
            "vcenter.cluster.name",
            "vcenter.datacenter.name",
            "vcenter.resource_pool.name",
        ],
        EntityType::VMwareDatastore => &["vcenter.datastore.name"],
        _ => &[],
    }
}

/// `descriptiveAttributeAliases`: other spellings of a descriptive key, read in order when
/// it is not there; the value is kept under the key itself.
fn descriptive_aliases(key: &str) -> &'static [&'static str] {
    match key {
        "device.manufacturer" => &["host.manufacturer"],
        "device.model.name" => &["host.model.name", "host.model"],
        "device.firmware.version" => &["host.firmware.version", "host.bios.version"],
        "host.serial_number" => &["device.serial_number"],
        _ => &[],
    }
}

/// `joinedListDescriptiveKeys`: the keys whose list is the fact, deduplicated and joined.
const JOINED_LIST_DESCRIPTIVE_KEYS: [&str; 2] = ["host.ip", "host.mac"];

/// A scalar as Node read it from the flattened attributes (`str`): a string trimmed, a number
/// or a boolean as written.
fn scalar_text(value: &AnyValue) -> Option<String> {
    match value {
        AnyValue::String(text) => Some(text.trim().to_string()).filter(|text| !text.is_empty()),
        AnyValue::Bool(flag) => Some(flag.to_string()),
        AnyValue::Int(number) => Some(number.to_string()),
        AnyValue::Double(number) => Some(crate::inventory::js::js_number_to_string(*number)),
        _ => None,
    }
}

/// The value of the resource attribute `key`, if any.
fn raw_value<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a AnyValue> {
    attributes
        .iter()
        .rev()
        .find(|attribute| attribute.key == key)
        .map(|attribute| &attribute.value)
}

/// `strOrFirst`: a scalar, or an array's first scalar.
fn str_or_first(attributes: &[KeyValue], key: &str) -> Option<String> {
    match raw_value(attributes, key)? {
        AnyValue::Array(items) => items.iter().find_map(scalar_text),
        value => scalar_text(value),
    }
}

/// `descriptiveList`: a list attribute's items, an array's or a comma-separated scalar's,
/// each split on its commas.
fn descriptive_list(attributes: &[KeyValue], key: &str) -> Vec<String> {
    match raw_value(attributes, key) {
        Some(AnyValue::Array(items)) => items
            .iter()
            .flat_map(|item| match item {
                AnyValue::String(text) => text.split(',').map(str::to_string).collect(),
                AnyValue::Int(number) => vec![number.to_string()],
                AnyValue::Double(number) => {
                    vec![crate::inventory::js::js_number_to_string(*number)]
                }
                AnyValue::Bool(flag) => vec![flag.to_string()],
                _ => Vec::new(),
            })
            .collect(),
        Some(AnyValue::String(text)) => text.split(',').map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

/// `isPlaceholderMac`: an all-zero MAC, which is the absence of one - six pairs of zeros,
/// each after the first led by at most one of `-`, `:` or `.` (`^0{2}([-:.]?0{2}){5}$`).
fn is_placeholder_mac(value: &str) -> bool {
    let mut characters = value.trim().chars().peekable();
    for pair in 0..6 {
        if pair > 0 && matches!(characters.peek(), Some('-' | ':' | '.')) {
            characters.next();
        }
        for _ in 0..2 {
            if characters.next() != Some('0') {
                return false;
            }
        }
    }
    characters.next().is_none()
}

/// `normalizeHostIpAddresses` with the Inventory's caps: trimmed, blank ones dropped,
/// deduplicated whatever their case, in their order, whole addresses only.
pub fn join_inventory_addresses(items: &[String]) -> Option<String> {
    const SEPARATOR: &str = ", ";
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<&str> = Vec::new();
    let mut length = 0usize;
    for raw in items {
        let trimmed = raw.trim();
        if trimmed.is_empty() || seen.contains(&trimmed.to_lowercase()) {
            continue;
        }
        let with_separator =
            trimmed.encode_utf16().count() + if kept.is_empty() { 0 } else { SEPARATOR.len() };
        if length + with_separator > MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH {
            break;
        }
        seen.insert(trimmed.to_lowercase());
        kept.push(trimmed);
        length += with_separator;
        if kept.len() >= MAX_INVENTORY_HOST_IP_ADDRESS_COUNT {
            break;
        }
    }
    (!kept.is_empty()).then(|| kept.join(SEPARATOR))
}

/// `truncateDescriptiveAttributeValue`: at most [`MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH`]
/// UTF-16 units, never half of a pair.
pub fn truncate_descriptive_value(value: &str) -> String {
    let mut units = 0usize;
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        let width = character.len_utf16();
        if units + width > MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH {
            break;
        }
        units += width;
        out.push(character);
    }
    out
}

/// `descriptiveValueFor`: one descriptive value under its own key - from the key or else one
/// of its other spellings, a list joined, anything else bounded.
fn descriptive_value_for(attributes: &[KeyValue], key: &str) -> Option<String> {
    let is_joined_list = JOINED_LIST_DESCRIPTIVE_KEYS.contains(&key);
    for source in std::iter::once(key).chain(descriptive_aliases(key).iter().copied()) {
        if is_joined_list {
            let mut items = descriptive_list(attributes, source);
            if key == "host.mac" {
                items.retain(|item| !is_placeholder_mac(item));
            }
            if let Some(joined) = join_inventory_addresses(&items) {
                return Some(joined);
            }
            continue;
        }
        if let Some(value) = str_or_first(attributes, source) {
            return Some(truncate_descriptive_value(&value));
        }
    }
    None
}

/// `descriptiveAttributesFor`: what Inventory keeps of an entity of `entity_type` beside its
/// identity, read from the resource's own attributes.
pub fn descriptive_attributes_for(
    entity_type: EntityType,
    attributes: &[KeyValue],
) -> BTreeMap<String, String> {
    descriptive_keys(entity_type)
        .iter()
        .filter_map(|key| {
            descriptive_value_for(attributes, key).map(|value| (key.to_string(), value))
        })
        .collect()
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

    let mut push = |mut entity: ExtractedRegistryEntity| {
        if is_membership_only(entity.entity_type) {
            return;
        }
        if seen.insert((entity.entity_type, entity.entity_key.clone())) {
            entity.descriptive_attributes =
                descriptive_attributes_for(entity.entity_type, raw_attributes);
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
            descriptive_attributes: BTreeMap::new(),
            resource_type: svc_id.as_ref().map(|_| "Service"),
            resource_id: svc_id,
            link_only: false,
        });
    }

    // 2. Host (`host`): link_only when `not_a_host_reason` fires (apps/pods never mint phantom Host rows).
    if let Some(host_name) = non_empty_attr(resource_attrs, "host.name") {
        let mut id = BTreeMap::new();
        id.insert("host.name".to_string(), host_name.to_string());
        let host_disqualified = not_a_host_reason(raw_attributes).is_some();
        let host_id = (!host_disqualified)
            .then(|| resource_stamps.get("oneuptime.host.id").cloned())
            .flatten();
        push(ExtractedRegistryEntity {
            entity_type: EntityType::Host,
            entity_key: entity_key(project_id, EntityType::Host, &id),
            display_name: clamp_display(host_name),
            identifying_attributes: id,
            descriptive_attributes: BTreeMap::new(),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn text(key: &str, value: &str) -> KeyValue {
        KeyValue {
            key: key.to_string(),
            value: AnyValue::String(value.to_string()),
        }
    }

    fn list(key: &str, values: &[&str]) -> KeyValue {
        KeyValue {
            key: key.to_string(),
            value: AnyValue::Array(
                values
                    .iter()
                    .map(|value| AnyValue::String((*value).to_string()))
                    .collect(),
            ),
        }
    }

    fn map(attributes: &[KeyValue]) -> BTreeMap<String, String> {
        attributes
            .iter()
            .map(|attribute| (attribute.key.clone(), attribute.value.to_attr_string()))
            .collect()
    }

    #[test]
    fn a_host_keeps_its_asset_facts_as_node_kept_them() {
        let attributes = [
            text("host.name", "web-01"),
            text("os.type", "linux"),
            text("os.description", " Ubuntu 24.04 "),
            text("host.id", "abc"),
            list(
                "host.ip",
                &["10.0.0.4", "FE80::1", "fe80::1, 10.0.0.5", " ", "10.0.0.4"],
            ),
            list("host.mac", &["00-00-00-00-00-00", "AA:BB:CC:DD:EE:FF"]),
            // Another spelling of the make, and the serial number's.
            text("host.manufacturer", "Dell"),
            text("device.serial_number", "SN-1"),
            text("android.os.security_patch", "2026-11-01"),
            text("oneuptime.agent.permissions.missing", "none"),
            text("host.type", "n2-standard-4"),
            text("telemetry.sdk.language", "go"),
        ];
        let entities = extract_registry_entities(
            "p1",
            &map(&attributes),
            &attributes,
            "",
            "",
            &BTreeMap::new(),
        );
        let host = entities
            .iter()
            .find(|entity| entity.entity_type == EntityType::Host)
            .map(|entity| entity.descriptive_attributes.clone())
            .unwrap_or_default();
        assert_eq!(
            host,
            BTreeMap::from([
                (
                    "android.os.security_patch".to_string(),
                    "2026-11-01".to_string()
                ),
                ("device.manufacturer".to_string(), "Dell".to_string()),
                ("host.id".to_string(), "abc".to_string()),
                (
                    "host.ip".to_string(),
                    "10.0.0.4, FE80::1, 10.0.0.5".to_string()
                ),
                ("host.mac".to_string(), "AA:BB:CC:DD:EE:FF".to_string()),
                ("host.serial_number".to_string(), "SN-1".to_string()),
                (
                    "oneuptime.agent.permissions.missing".to_string(),
                    "none".to_string()
                ),
                ("os.description".to_string(), "Ubuntu 24.04".to_string()),
                ("os.type".to_string(), "linux".to_string()),
            ])
        );
    }

    #[test]
    fn each_kind_keeps_its_own_keys_and_no_other() {
        let attributes = [
            text("service.name", "checkout"),
            text("service.version", "1.2.3"),
            text("telemetry.sdk.language", "nodejs"),
            text("telemetry.sdk.version", "1.30.0"),
            text("openstack.instance.name", "Web-1"),
            text("openstack.instance.flavor", "m1.small"),
            text("openstack.hypervisor.name", "compute1"),
            list("container.image.tags", &[" ", "v2", "latest"]),
        ];
        assert_eq!(
            descriptive_attributes_for(EntityType::Service, &attributes),
            BTreeMap::from([
                ("telemetry.sdk.language".to_string(), "nodejs".to_string()),
                ("telemetry.sdk.version".to_string(), "1.30.0".to_string()),
            ])
        );
        assert_eq!(
            descriptive_attributes_for(EntityType::OpenStackInstance, &attributes),
            BTreeMap::from([
                (
                    "openstack.hypervisor.name".to_string(),
                    "compute1".to_string()
                ),
                (
                    "openstack.instance.flavor".to_string(),
                    "m1.small".to_string()
                ),
                ("openstack.instance.name".to_string(), "Web-1".to_string()),
            ])
        );
        assert_eq!(
            descriptive_attributes_for(EntityType::Container, &attributes),
            BTreeMap::from([("container.image.tags".to_string(), "v2".to_string())])
        );
        assert!(descriptive_attributes_for(EntityType::KubernetesCluster, &attributes).is_empty());
    }

    #[test]
    fn a_long_value_is_cut_and_a_long_list_stops_at_a_whole_address() {
        let long = "x".repeat(300);
        let cut = truncate_descriptive_value(&format!("{}😀", "a".repeat(255)));
        assert_eq!(cut.encode_utf16().count(), 255);
        assert_eq!(
            descriptive_attributes_for(EntityType::Host, &[text("os.description", &long)])
                .get("os.description")
                .map(|value| value.len()),
            Some(MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH)
        );
        let addresses: Vec<String> = (0..60).map(|n| format!("10.0.{n}.1")).collect();
        let joined = join_inventory_addresses(&addresses).unwrap_or_default();
        assert_eq!(
            joined.split(", ").count(),
            MAX_INVENTORY_HOST_IP_ADDRESS_COUNT
        );
        let wide: Vec<String> = (0..60)
            .map(|n| format!("2001:db8::{n:04}:aaaa:bbbb"))
            .collect();
        let joined = join_inventory_addresses(&wide).unwrap_or_default();
        assert!(joined.len() <= MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH);
        assert!(joined.ends_with("bbbb"));
        assert_eq!(join_inventory_addresses(&[" ".to_string()]), None);
    }

    #[test]
    fn an_all_zero_mac_is_no_address() {
        for zero in [
            "00:00:00:00:00:00",
            "00-00-00-00-00-00",
            "000000000000",
            " 0000.0000.0000 ",
        ] {
            assert!(is_placeholder_mac(zero), "{zero}");
        }
        for real in [
            "00:00:00:00:00:01",
            "00::00:00:00:00:00",
            "00:00:00:00:00",
            "aa:bb:cc:dd:ee:ff",
        ] {
            assert!(!is_placeholder_mac(real), "{real}");
        }
    }
}
