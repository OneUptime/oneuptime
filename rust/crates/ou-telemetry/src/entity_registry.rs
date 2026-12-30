//! What telemetry tells Inventory (`EntityRegistry.ts`, `EntityRelationship.ts`,
//! `InventoryItemService.ts`).
//!
//! The entities a resource names (`resource_entities`) are kept as `"InventoryItem"` rows
//! (`source = 'discovered'`), each found by its entity key, and what runs on what among them as
//! `"InventoryItemRelationship"` rows (`runs-on`, `hosted-on`, `member-of`, `part-of`).

mod last_said;
mod names;

use crate::correlation::EntityType;
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::resource_entities::{entities_of_resource, scalar_text, ResourceEntity};
use crate::service_resolution::{
    extract_oneuptime_label_names, not_a_host_reason, rum_client_kind_of_resource,
    SERVICE_ENTITY_TYPE,
};
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use last_said::LastSaid;
pub(crate) use last_said::{digest, Teller};
use names::ItemName;
use ou_config::js::{number_to_string, trim as js_trim};
use ou_db_pg::inventory_items::{bring_back, IS_BACK_WITH_TELEMETRY_SQL, MANAGED_DEVICE};
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{FromRow, PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// Per-entity-type registry caps (`EntityRegistry.DEFAULT_ENTITY_BUDGET`).
fn entity_budget(entity_type: EntityType) -> i64 {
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
fn is_membership_only(entity_type: EntityType) -> bool {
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
fn infer_relationship_type(from: EntityType, to: EntityType) -> Option<&'static str> {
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
        _ => None,
    }
}

/// An entity of a resource as Inventory keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ExtractedRegistryEntity {
    /// What it is, and what it is known by.
    pub entity: ResourceEntity,
    /// Its key in its project.
    pub entity_key: String,
    /// What it is called.
    name: ItemName,
    /// What is kept of it beside its identity.
    pub descriptive_attributes: BTreeMap<String, String>,
    /// The table and the id of the row that is this entity's own (`"Service"`, `"Host"`,
    /// `"KubernetesCluster"`).
    pub resource: Option<(&'static str, String)>,
    /// The resource only names it, as an application does its host: it is linked to the item
    /// there is, and makes none.
    pub link_only: bool,
}

impl ExtractedRegistryEntity {
    fn entity_type(&self) -> EntityType {
        self.entity.entity_type
    }

    /// The same, without `details` that it says and that are not taken.
    fn without(&self, details: &[String]) -> Self {
        let mut taken = self.clone();
        (taken.descriptive_attributes).retain(|detail, _| !details.contains(detail));
        taken.name = self.name.without(details);
        taken
    }

    /// `"resourceType"` and `"resourceId"`.
    fn resource_columns(&self) -> (Option<&'static str>, Option<&str>) {
        self.resource
            .as_ref()
            .map(|(table, id)| (*table, id.as_str()))
            .unzip()
    }
}

/// Directed co-occurrence edge between two promoted entities.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CoOccurrenceEdge {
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

/// `MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH`: the longest descriptive value kept, in UTF-16
/// units; a joined `host.ip` or `host.mac` list has its own cap.
pub const MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH: usize = 256;

/// `MAX_INVENTORY_HOST_IP_ADDRESS_COUNT`: the most addresses a joined list keeps.
const MAX_INVENTORY_HOST_IP_ADDRESS_COUNT: usize = 32;

/// `MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH`: the longest a joined list is.
const MAX_INVENTORY_HOST_IP_ADDRESSES_LENGTH: usize = 512;

/// `descriptiveAttributeKeysByType`: what Inventory keeps of each kind beside its identity,
/// last writer wins and never pruned - a host's is the catalogue of what its Attributes card
/// and a CMDB export show; a platform's own name keeps the platform's spelling of it.
fn descriptive_keys(entity_type: EntityType) -> &'static [&'static str] {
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
        // The datacenter is part of their identity, kept there in lower case: here it is as
        // vCenter spells it, for the line under the name and the filter, as a VM has it.
        EntityType::VMwareCluster => &["vcenter.cluster.name", "vcenter.datacenter.name"],
        EntityType::VMwareHost => &[
            "vcenter.host.name",
            "vcenter.cluster.name",
            "vcenter.datacenter.name",
        ],
        EntityType::VMwareVirtualMachine => &[
            "vcenter.vm.name",
            "vcenter.vm_template.name",
            "vcenter.host.name",
            "vcenter.cluster.name",
            "vcenter.datacenter.name",
            "vcenter.resource_pool.name",
        ],
        EntityType::VMwareDatastore => &["vcenter.datastore.name", "vcenter.datacenter.name"],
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
                    vec![number_to_string(*number)]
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
    let mut characters = js_trim(value).chars().peekable();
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
fn join_inventory_addresses(items: &[String]) -> Option<String> {
    const SEPARATOR: &str = ", ";
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<&str> = Vec::new();
    let mut length = 0usize;
    for raw in items {
        let trimmed = js_trim(raw);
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
fn truncate_descriptive_value(value: &str) -> String {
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
fn descriptive_attributes_for(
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

/// Whether what a resource calls its host is one that it does not describe, so that it registers
/// none: a container and an app name the machine they run on. A page and a mobile app name their
/// own device, which nothing else reports.
fn names_a_host_it_is_not(attributes: &[KeyValue]) -> bool {
    match not_a_host_reason(attributes) {
        Some("Application") => rum_client_kind_of_resource(attributes).is_none(),
        reason => reason.is_some(),
    }
}

/// The entities Inventory keeps of a resource, by its `attribute_texts` and its attributes as
/// sent. `primary_entity_type` and `primary_entity_id` say whose its telemetry is,
/// `resource_stamps` which rows the resolver found for it.
pub(crate) fn extract_registry_entities(
    project_id: &str,
    texts: &BTreeMap<String, String>,
    raw_attributes: &[KeyValue],
    primary_entity_type: &str,
    primary_entity_id: &str,
    resource_stamps: &BTreeMap<String, String>,
) -> Vec<ExtractedRegistryEntity> {
    let stamped = |key: &str| resource_stamps.get(key).cloned();
    let names_a_host_it_is_not = names_a_host_it_is_not(raw_attributes);
    let extract = |entity: ResourceEntity| {
        let link_only = entity.entity_type == EntityType::Host && names_a_host_it_is_not;
        let resource = match entity.entity_type {
            EntityType::Service => {
                Some("Service").zip(stamped("oneuptime.service.id").or_else(|| {
                    let is_a_service_s = primary_entity_type == SERVICE_ENTITY_TYPE
                        && Uuid::parse_str(primary_entity_id).is_ok();
                    is_a_service_s.then(|| primary_entity_id.to_string())
                }))
            }
            EntityType::Host if !link_only => Some("Host").zip(stamped("oneuptime.host.id")),
            EntityType::KubernetesCluster => {
                Some("KubernetesCluster").zip(stamped("oneuptime.kubernetes.cluster.id"))
            }
            _ => None,
        };
        ExtractedRegistryEntity {
            entity_key: entity.key(project_id),
            name: ItemName::of(&entity, texts),
            descriptive_attributes: descriptive_attributes_for(entity.entity_type, raw_attributes),
            resource,
            link_only,
            entity,
        }
    };
    entities_of_resource(texts)
        .into_iter()
        .filter(|entity| !is_membership_only(entity.entity_type))
        .map(extract)
        .collect()
}

/// What tells one resource's entities from another's in the fence that lets each set be
/// written once a window: the keys, and the labels, since two resources that name the same
/// entities may each bring labels of their own.
pub(crate) fn registry_signature(
    entities: &[ExtractedRegistryEntity],
    raw_attributes: &[KeyValue],
) -> String {
    let mut parts: Vec<String> = entities
        .iter()
        .map(|entity| {
            if entity.link_only {
                format!("L:{}:{}", entity.entity_type().as_str(), entity.entity_key)
            } else {
                entity.entity_key.clone()
            }
        })
        .collect();
    let labels = extract_oneuptime_label_names(raw_attributes);
    parts.extend(labels.into_iter().map(|label| format!("label:{label}")));
    parts.sort();
    parts.join(",")
}

/// Which details a resource says of its entities: what tells one kind of its telemetry from
/// another in the fence that lets each be heard once a window.
pub(crate) fn details_said(entities: &[ExtractedRegistryEntity]) -> String {
    let details = entities.iter().map(|entity| {
        let details: Vec<&String> = entity.descriptive_attributes.keys().collect();
        (&entity.entity_key, details)
    });
    format!("{:?}", details.collect::<Vec<_>>())
}

/// All that a resource says of its entities.
pub(crate) fn all_said(entities: &[ExtractedRegistryEntity]) -> String {
    let all = entities.iter().map(|entity| {
        let details = &entity.descriptive_attributes;
        (&entity.entity_key, &entity.name, &entity.resource, details)
    });
    format!("{:?}", all.collect::<Vec<_>>())
}

/// What runs on or belongs to what among the entities one resource names, each once.
fn derive_cooccurrence_edges(entities: &[&ExtractedRegistryEntity]) -> Vec<CoOccurrenceEdge> {
    let mut edges = Vec::new();
    for from in entities {
        for to in entities {
            let related = infer_relationship_type(from.entity_type(), to.entity_type());
            if let Some(relationship_type) = related.filter(|_| from.entity_key != to.entity_key) {
                edges.push(CoOccurrenceEdge {
                    from_entity_key: from.entity_key.clone(),
                    to_entity_key: to.entity_key.clone(),
                    relationship_type,
                });
            }
        }
    }
    edges
}

fn to_json(map: &BTreeMap<String, String>) -> Value {
    let entries = map
        .iter()
        .map(|(key, value)| (key.clone(), Value::String(value.clone())));
    Value::Object(entries.collect::<Map<_, _>>())
}

/// How long an item that was seen is not written as seen again: less than the fence of a
/// resource, so that an item only one resource names is written each time that one may, and an
/// item every pod of a cluster names is not written by each of them.
const SEEN_AGAIN_AFTER: Duration = Duration::minutes(4);

/// An item as it stands.
struct HeldItem {
    id: Uuid,
    entity_type: String,
    entity_key: String,
    display_name: Option<String>,
    descriptive_attributes: Option<Value>,
    labels: Option<Value>,
    resource_type: Option<String>,
    resource_id: Option<Uuid>,
    last_seen_at: Option<DateTime<Utc>>,
    /// Whether it is back in the list, or telemetry's again, now that telemetry shows it.
    is_back_with_telemetry: bool,
}

impl FromRow<'_, PgRow> for HeldItem {
    fn from_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            entity_type: row.try_get("entityType")?,
            entity_key: row.try_get("entityKey")?,
            display_name: row.try_get("displayName")?,
            descriptive_attributes: row.try_get("descriptiveAttributes")?,
            labels: row.try_get("labels")?,
            resource_type: row.try_get("resourceType")?,
            resource_id: row.try_get("resourceId")?,
            last_seen_at: row.try_get("lastSeenAt")?,
            is_back_with_telemetry: row.try_get("isBackWithTelemetry")?,
        })
    }
}

impl HeldItem {
    fn name(&self) -> &str {
        self.display_name.as_deref().unwrap_or_default()
    }

    /// What it is called from now on, when `entity` says so.
    fn new_name(&self, entity: &ExtractedRegistryEntity) -> Option<String> {
        let learned = self.descriptive_attributes.as_ref().unwrap_or(&Value::Null);
        entity.name.for_held(self.name(), learned)
    }

    /// Whether `entity` and `labels` say anything of it that is not kept yet, as that it is there
    /// at all of one OneUptime archived.
    fn lacks(&self, entity: &ExtractedRegistryEntity, labels: &[String]) -> bool {
        let learned = |key: &str| self.descriptive_attributes.as_ref()?.get(key)?.as_str();
        let held_labels: Vec<&str> = self
            .labels
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        self.is_back_with_telemetry
            || entity
                .descriptive_attributes
                .iter()
                .any(|(key, value)| learned(key) != Some(value))
            || labels
                .iter()
                .any(|label| !held_labels.contains(&label.as_str()))
            || entity.resource.as_ref().is_some_and(|(table, id)| {
                self.resource_type.as_deref() != Some(MANAGED_DEVICE)
                    && (self.resource_type.as_deref() != Some(table)
                        || self.resource_id.map(|held| held.to_string()).as_deref() != Some(id))
            })
    }
}

/// The items there are of `entities`, by kind and key.
async fn held_items(
    pool: &PgPool,
    project_id: &str,
    entities: &[ExtractedRegistryEntity],
) -> Result<HashMap<(String, String), HeldItem>, sqlx::Error> {
    let keys: Vec<&str> = entities
        .iter()
        .map(|entity| entity.entity_key.as_str())
        .collect();
    let sql = format!(
        r#"SELECT "_id", "entityType", "entityKey", "displayName", "descriptiveAttributes", "labels",
                  "resourceType", "resourceId", "lastSeenAt",
                  {IS_BACK_WITH_TELEMETRY_SQL} AS "isBackWithTelemetry"
           FROM "InventoryItem"
           WHERE "projectId" = $1::uuid
             AND "entityKey" = ANY($2::text[])
             AND "deletedAt" IS NULL"#
    );
    let items: Vec<HeldItem> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(&keys)
        .fetch_all(pool)
        .await?;
    Ok(items
        .into_iter()
        .map(|item| ((item.entity_type.clone(), item.entity_key.clone()), item))
        .collect())
}

/// Writes what `entity` and `labels` say of the item `held`, which is back in the list if only
/// OneUptime took it out. What a person wrote on it stays, also when it was written since the item
/// was read, and so does the device of a device manager that it is ([`MANAGED_DEVICE`]).
async fn update_item(
    pool: &PgPool,
    project_id: &str,
    held: &HeldItem,
    entity: &ExtractedRegistryEntity,
    labels: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    if held.is_back_with_telemetry {
        bring_back(pool, held.id).await?;
    }
    let descriptive = (!entity.descriptive_attributes.is_empty())
        .then(|| to_json(&entity.descriptive_attributes));
    let (resource_type, resource_id) = entity.resource_columns();
    // Labels are joined: sorted, each once, at most a hundred, of which the new ones stay. A
    // dimension that Node kept without its value gives way to the label with it.
    sqlx::query(
        r#"UPDATE "InventoryItem"
           SET "displayName" = CASE
                   WHEN $4::text IS NOT NULL AND COALESCE("displayName", '') = $5 THEN $4
                   ELSE "displayName"
               END,
               "descriptiveAttributes" = CASE
                   WHEN $6::jsonb IS NULL THEN "descriptiveAttributes"
                   ELSE COALESCE("descriptiveAttributes", '{}'::jsonb) || $6::jsonb
               END,
               "resourceType" = CASE WHEN "resourceType" = 'ManagedDevice' THEN "resourceType"
                                     ELSE COALESCE($7, "resourceType") END,
               "resourceId" = CASE WHEN "resourceType" = 'ManagedDevice' THEN "resourceId"
                                   ELSE COALESCE($8::uuid, "resourceId") END,
               "labels" = CASE WHEN $9::jsonb IS NULL THEN "labels" ELSE (
                   SELECT jsonb_agg("label" ORDER BY "label" COLLATE "C")
                   FROM (
                       SELECT "label"
                       FROM (
                           SELECT "label", 0 AS "turn"
                           FROM jsonb_array_elements_text($9::jsonb) AS "brought"("label")
                           UNION ALL
                           SELECT "label", 1
                           FROM jsonb_array_elements_text(
                               CASE jsonb_typeof("labels") WHEN 'array' THEN "labels" ELSE '[]'::jsonb END
                           ) AS "held"("label")
                           WHERE "label" <> ALL (
                               SELECT split_part("whole"."label", ':', 1)
                               FROM jsonb_array_elements_text($9::jsonb) AS "whole"("label")
                           )
                       ) AS "both"
                       GROUP BY "label"
                       ORDER BY MIN("turn"), "label" COLLATE "C"
                       LIMIT 100
                   ) AS "kept"
               ) END,
               "lastSeenAt" = GREATEST(COALESCE("lastSeenAt", $10), $10),
               "coarseLastSeenAt" = GREATEST(COALESCE("coarseLastSeenAt", $11), $11),
               "updatedAt" = $10
           WHERE "projectId" = $1::uuid
             AND "entityType" = $2
             AND "entityKey" = $3
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(entity.entity_type().as_str())
    .bind(&entity.entity_key)
    .bind(held.new_name(entity))
    .bind(held.name())
    .bind(descriptive)
    .bind(resource_type)
    .bind(resource_id)
    .bind(labels)
    .bind(now)
    .bind(coarse_last_seen_day(now))
    .execute(pool)
    .await?;
    Ok(())
}

/// Makes the item of `entity`, unless the project has as many of its kind as it may: those that are
/// silent, and archived because a person wrote on them, are not counted. One that was made since,
/// or was deleted and is seen again, keeps its name and what is written on it.
async fn insert_item(
    pool: &PgPool,
    project_id: &str,
    entity: &ExtractedRegistryEntity,
    labels: Option<&Value>,
    now: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let entity_type = entity.entity_type();
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint
           FROM "InventoryItem"
           WHERE "projectId" = $1::uuid
             AND "entityType" = $2
             AND "source" = 'discovered'
             AND "autoArchivedAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(entity_type.as_str())
    .fetch_one(pool)
    .await?;
    if count >= entity_budget(entity_type) {
        return Ok(());
    }
    let descriptive = (!entity.descriptive_attributes.is_empty())
        .then(|| to_json(&entity.descriptive_attributes));
    let (resource_type, resource_id) = entity.resource_columns();
    sqlx::query(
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
           SET "displayName" = COALESCE(NULLIF("InventoryItem"."displayName", ''), EXCLUDED."displayName"),
               "descriptiveAttributes" = CASE
                   WHEN EXCLUDED."descriptiveAttributes" IS NULL THEN "InventoryItem"."descriptiveAttributes"
                   ELSE COALESCE("InventoryItem"."descriptiveAttributes", '{}'::jsonb) || EXCLUDED."descriptiveAttributes"
               END,
               "resourceType" = CASE
                   WHEN "InventoryItem"."resourceType" = 'ManagedDevice' THEN "InventoryItem"."resourceType"
                   ELSE COALESCE(EXCLUDED."resourceType", "InventoryItem"."resourceType")
               END,
               "resourceId" = CASE
                   WHEN "InventoryItem"."resourceType" = 'ManagedDevice' THEN "InventoryItem"."resourceId"
                   ELSE COALESCE(EXCLUDED."resourceId", "InventoryItem"."resourceId")
               END,
               "labels" = COALESCE("InventoryItem"."labels", EXCLUDED."labels"),
               "lastSeenAt" = GREATEST(COALESCE("InventoryItem"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
               "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItem"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
               "deletedAt" = NULL,
               "updatedAt" = EXCLUDED."updatedAt""#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(entity_type.as_str())
    .bind(&entity.entity_key)
    .bind(entity.name.for_new())
    .bind(to_json(&entity.entity.identity))
    .bind(descriptive)
    .bind(resource_type)
    .bind(resource_id)
    .bind(labels)
    .bind(now)
    .bind(coarse_last_seen_day(now))
    .execute(pool)
    .await?;
    Ok(())
}

/// Keeps `entities` as items of the project's Inventory, and what runs on what among them
/// (`EntityRegistry.reconcileEntityRegistryThrottled`).
pub(crate) async fn reconcile_entities_in_pg(
    pool: &PgPool,
    project_id: &str,
    entities: &[ExtractedRegistryEntity],
    raw_attributes: &[KeyValue],
    now: DateTime<Utc>,
) {
    let linked = write_items(pool, project_id, entities, raw_attributes, None, now).await;
    write_relationships(pool, project_id, &linked, now).await;
}

/// Keeps `entities` as items of the project's Inventory, as `teller` may tell of them. Those whose
/// relationships are to be kept. A write that fails is logged and made again in the next window:
/// telemetry is not refused for it.
pub(crate) async fn write_items<'e>(
    pool: &PgPool,
    project_id: &str,
    entities: &'e [ExtractedRegistryEntity],
    raw_attributes: &[KeyValue],
    teller: Option<Teller<'_>>,
    now: DateTime<Utc>,
) -> Vec<&'e ExtractedRegistryEntity> {
    if entities.is_empty() || Uuid::parse_str(project_id).is_err() {
        return Vec::new();
    }
    let held = match held_items(pool, project_id, entities).await {
        Ok(held) => held,
        Err(err) => {
            tracing::warn!(project_id, error = %err, "Inventory's items could not be read; nothing is written of this resource.");
            return Vec::new();
        }
    };
    let labels = extract_oneuptime_label_names(raw_attributes);
    let labels_json = (!labels.is_empty()).then(|| Value::from(labels.clone()));
    let mut last_said = LastSaid::of(teller, project_id, entities, now).await;

    let mut linked: Vec<&ExtractedRegistryEntity> = Vec::new();
    for entity in entities {
        let entity_type = entity.entity_type().as_str();
        let item = held.get(&(entity_type.to_string(), entity.entity_key.clone()));
        if entity.link_only {
            linked.extend(item.map(|_| entity));
            continue;
        }
        linked.push(entity);
        let held_details = item.and_then(|item| item.descriptive_attributes.as_ref());
        let heard = last_said.hear(entity, held_details).await;
        let entity = heard.as_ref();
        let written = match item {
            Some(item) => {
                let was_just_seen = item
                    .last_seen_at
                    .is_some_and(|seen| now.signed_duration_since(seen) < SEEN_AGAIN_AFTER);
                if was_just_seen && item.new_name(entity).is_none() && !item.lacks(entity, &labels)
                {
                    continue;
                }
                update_item(pool, project_id, item, entity, labels_json.as_ref(), now).await
            }
            None => insert_item(pool, project_id, entity, labels_json.as_ref(), now).await,
        };
        if let Err(err) = written {
            tracing::warn!(project_id, entity_type, error = %err, "An item of Inventory could not be written.");
        }
    }
    linked
}

/// Keeps what runs on what among the entities `linked` of one resource.
pub(crate) async fn write_relationships(
    pool: &PgPool,
    project_id: &str,
    linked: &[&ExtractedRegistryEntity],
    now: DateTime<Utc>,
) {
    for edge in derive_cooccurrence_edges(linked) {
        let written = sqlx::query(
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
        .bind(coarse_last_seen_day(now))
        .execute(pool)
        .await;
        if let Err(err) = written {
            tracing::warn!(project_id, error = %err, "What an item of Inventory runs on could not be written.");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resource_entities::attribute_texts;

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

    /// What runs on what, over every pair of the kinds resources name, as Node had it.
    #[test]
    fn what_is_related_to_what_is_as_node_had_it() -> Result<(), Box<dyn std::error::Error>> {
        let node: Value =
            serde_json::from_str(include_str!("../tests/fixtures/node_inventory_items.json"))?;
        let related: HashSet<(String, String, String)> =
            serde_json::from_value(node["related"].clone())?;
        let kinds = [
            EntityType::Service,
            EntityType::Host,
            EntityType::Container,
            EntityType::KubernetesCluster,
            EntityType::KubernetesNamespace,
            EntityType::KubernetesNode,
            EntityType::KubernetesPod,
            EntityType::KubernetesDeployment,
            EntityType::CephCluster,
            EntityType::ProxmoxCluster,
            EntityType::ProxmoxNode,
            EntityType::ProxmoxGuest,
            EntityType::VMwareVCenter,
            EntityType::VMwareCluster,
            EntityType::VMwareHost,
            EntityType::VMwareVirtualMachine,
            EntityType::VMwareDatastore,
            EntityType::DockerSwarmCluster,
            EntityType::StorageArray,
            EntityType::XcpNgPool,
            EntityType::OpenStackCloud,
            EntityType::OpenStackHypervisor,
            EntityType::OpenStackInstance,
        ];
        let mut found = HashSet::new();
        for from in kinds {
            for to in kinds {
                if let Some(how) = infer_relationship_type(from, to) {
                    let edge = [from.as_str(), to.as_str(), how].map(str::to_string);
                    found.insert(edge.into());
                }
            }
        }
        // Node also related two kinds of which no item is made.
        let of_items: HashSet<(String, String, String)> = related
            .into_iter()
            .filter(|(from, _, _)| !["service.instance", "process"].contains(&from.as_str()))
            .collect();
        assert_eq!(found, of_items);
        Ok(())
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
            &attribute_texts(&attributes),
            &attributes,
            "",
            "",
            &BTreeMap::new(),
        );
        let host = entities
            .iter()
            .find(|entity| entity.entity_type() == EntityType::Host)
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

    /// Node's `TelemetryEntityHostResource.test.ts`.
    #[test]
    fn a_host_is_registered_by_its_own_telemetry_and_a_device_by_the_app_that_names_it() {
        type Attributes = &'static [(&'static str, &'static str)];
        const HOST: Attributes = &[
            ("host.name", "db-01"),
            ("host.id", "4e1b9c7d-2a3f-4b5c-8d6e-9f0a1b2c3d4e"),
            ("os.type", "linux"),
        ];
        const APP: Attributes = &[
            ("host.name", "db-01"),
            ("service.name", "billing"),
            ("telemetry.sdk.name", "opentelemetry"),
            ("telemetry.sdk.language", "java"),
        ];
        // Whether a resource registers its host, or only links one that is there. None: it names
        // no host.
        let registers = |attributes: Attributes, more: Attributes| {
            let attributes: Vec<KeyValue> = attributes
                .iter()
                .chain(more)
                .map(|(key, value)| text(key, value))
                .collect();
            let entities = extract_registry_entities(
                "p1",
                &attribute_texts(&attributes),
                &attributes,
                "",
                "",
                &BTreeMap::new(),
            );
            entities
                .iter()
                .find(|entity| entity.entity_type() == EntityType::Host)
                .map(|host| !host.link_only)
        };
        let cases: [(&str, Attributes, Attributes, Option<bool>); 12] = [
            ("a host's collector", HOST, &[], Some(true)),
            (
                "the Docker Agent",
                HOST,
                &[("container.runtime", "docker"), ("container.id", "8cb8")],
                Some(false),
            ),
            (
                "the Podman Agent",
                HOST,
                &[("container.runtime", "podman"), ("container.id", "8cb8")],
                Some(false),
            ),
            (
                "a container",
                HOST,
                &[("container.id", "f7c0")],
                Some(false),
            ),
            (
                "a node of Kubernetes",
                HOST,
                &[("k8s.node.name", "n1")],
                None,
            ),
            ("an app on a machine", APP, &[], Some(false)),
            (
                "an app in a container",
                APP,
                &[("container.id", "f7c0")],
                Some(false),
            ),
            ("an app in a pod", APP, &[("k8s.pod.name", "shop-1")], None),
            (
                "a mobile app that names its device",
                APP,
                &[("device.model.identifier", "Elo-i3-15")],
                Some(true),
            ),
            (
                "an app that its key says is a mobile one",
                APP,
                &[("oneuptime.rum.client.kind", "mobile")],
                Some(true),
            ),
            (
                "a page that names its device",
                APP,
                &[("browser.language", "en-US")],
                Some(true),
            ),
            (
                "a mobile app that names no device",
                &APP[1..],
                &[("device.model.identifier", "Pixel 9")],
                None,
            ),
        ];
        for (sender, attributes, more, expected) in cases {
            assert_eq!(registers(attributes, more), expected, "{sender}");
        }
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
