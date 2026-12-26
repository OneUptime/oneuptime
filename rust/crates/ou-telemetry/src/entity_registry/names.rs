//! What Inventory calls an item it found (Node's `INVENTORY_DISPLAY_NAME_RULES`,
//! `getGeneratedNameUpdate`).
//!
//! An item goes by the name its source gives it, in the source's spelling, and by its id only
//! while no source has told a name. A new name replaces one the server gave: a name a person
//! typed stays, whatever is reported later.

use super::EntityType;
use crate::inventory::xcp_ng::default_pool_name;
use crate::resource_entities::ResourceEntity;
use ou_config::js::{trim as js_trim, utf16_prefix};
use serde_json::Value;
use std::collections::BTreeMap;

/// `ColumnLength.ShortText`: the longest name an item has, in UTF-16 units.
const MAX_NAME_LENGTH: usize = 100;

/// The attributes that hold the name of an entity of a kind, in the order they are read.
fn name_keys(entity_type: EntityType) -> &'static [&'static str] {
    match entity_type {
        EntityType::Service => &["service.name"],
        EntityType::Host => &["host.name"],
        EntityType::KubernetesCluster => &["k8s.cluster.name"],
        EntityType::KubernetesNamespace => &["k8s.namespace.name"],
        EntityType::KubernetesNode => &["k8s.node.name"],
        EntityType::KubernetesPod => &["k8s.pod.name"],
        EntityType::KubernetesDeployment => &["k8s.deployment.name"],
        EntityType::ProxmoxCluster => &["proxmox.cluster.name"],
        EntityType::ProxmoxNode => &["proxmox.node.name"],
        EntityType::ProxmoxGuest => &["proxmox.guest.name"],
        EntityType::OpenStackCloud => &["openstack.cloud.name"],
        EntityType::OpenStackHypervisor => &["openstack.hypervisor.name"],
        EntityType::OpenStackInstance => &["openstack.instance.name"],
        EntityType::CephCluster => &["ceph.cluster.name"],
        EntityType::StorageArray => &["storage.array.name"],
        EntityType::XcpNgPool => &["xcp_ng.pool.name"],
        EntityType::DockerSwarmCluster => &["docker.swarm.cluster.name"],
        EntityType::VMwareVCenter => &["vmware.vcenter.name"],
        EntityType::VMwareCluster => &["vcenter.cluster.name"],
        EntityType::VMwareHost => &["vcenter.host.name"],
        // A template has no name of a machine, only its own.
        EntityType::VMwareVirtualMachine => &["vcenter.vm.name", "vcenter.vm_template.name"],
        EntityType::VMwareDatastore => &["vcenter.datastore.name"],
        _ => &[],
    }
}

/// The attribute that is the id of an entity of a kind whose name is no part of its identity.
fn id_key(entity_type: EntityType) -> Option<&'static str> {
    match entity_type {
        EntityType::KubernetesNode => Some("k8s.node.uid"),
        EntityType::KubernetesPod => Some("k8s.pod.uid"),
        EntityType::ProxmoxGuest => Some("proxmox.guest.vmid"),
        EntityType::OpenStackInstance => Some("openstack.instance.id"),
        EntityType::XcpNgPool => Some("xcp_ng.pool.id"),
        EntityType::VMwareVirtualMachine => Some("vcenter.vm.id"),
        _ => None,
    }
}

/// A name as it is kept: without outer white space and no longer than the column; none of a
/// blank one.
fn as_name(text: &str) -> Option<String> {
    let name = js_trim(text);
    (!name.is_empty()).then(|| utf16_prefix(name, MAX_NAME_LENGTH).to_string())
}

/// What an item can be called by what a resource says of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ItemName {
    entity_type: EntityType,
    /// The name the resource gives it.
    said: Option<String>,
    /// The uid of a node or a pod that nobody names, as the resource spells it.
    uid: Option<String>,
    /// What it is called by its identity, then what earlier versions made of the identity.
    by_identity: Vec<String>,
}

impl ItemName {
    /// The names of `entity` in the texts of the resource that names it.
    pub(super) fn of(entity: &ResourceEntity, texts: &BTreeMap<String, String>) -> Self {
        let entity_type = entity.entity_type;
        let id = id_key(entity_type).and_then(|key| entity.identity.get(key));
        let said = name_keys(entity_type)
            .iter()
            .filter_map(|key| as_name(texts.get(*key)?))
            // A pool nobody named reports its UUID as its name.
            .find(|name| {
                entity_type != EntityType::XcpNgPool
                    || id.is_none_or(|id| *id != name.to_lowercase())
            });
        let of_identity = |key: &&str| entity.identity.get(*key).cloned();
        let pool = id.filter(|_| entity_type == EntityType::XcpNgPool);
        let is_by_uid = matches!(
            entity_type,
            EntityType::KubernetesNode | EntityType::KubernetesPod
        );
        let uid = id_key(entity_type).filter(|_| is_by_uid && id.is_some());
        let named = name_keys(entity_type).iter().find_map(of_identity);
        // Before a kind had a rule its items were called by the longest `*.name` of their
        // identity: a virtual machine by its vCenter.
        let longest = entity
            .identity
            .iter()
            .filter(|(key, _)| key.ends_with(".name"))
            .max_by_key(|(key, _)| key.len())
            .map(|(_, value)| value.clone());
        let mut by_identity: Vec<String> = [
            pool.map(|id| default_pool_name(None, id)),
            named,
            id.cloned(),
            longest,
        ]
        .into_iter()
        .flatten()
        .filter_map(|name| as_name(&name))
        .collect();
        by_identity.dedup();
        Self {
            entity_type,
            said,
            uid: uid.and_then(|key| as_name(texts.get(key)?)),
            by_identity,
        }
    }

    /// The same, where the `details` of the resource are not taken: a name among them neither.
    pub(super) fn without(&self, details: &[String]) -> Self {
        let mut name = self.clone();
        let is_among = |key: &&str| details.iter().any(|detail| detail == key);
        if name_keys(self.entity_type).iter().any(is_among) {
            name.said = None;
        }
        name
    }

    /// What it is called while nothing names it.
    fn unnamed(&self) -> Option<&String> {
        self.uid.as_ref().or(self.by_identity.first())
    }

    /// What a new item is called.
    pub(super) fn for_new(&self) -> &str {
        self.said
            .as_ref()
            .or(self.unnamed())
            .map_or("", String::as_str)
    }

    /// What an item called `held`, of which `learned` was reported before, is called from now
    /// on; none when its name stays.
    pub(super) fn for_held(&self, held: &str, learned: &Value) -> Option<String> {
        let learned: Vec<String> = name_keys(self.entity_type)
            .iter()
            .filter_map(|key| as_name(learned.get(key)?.as_str()?))
            .collect();
        let name = self.said.as_ref().or(learned.first()).or(self.unnamed())?;
        // A name learned before gives way to the one said now, not to another learned one.
        let is_ours = held.is_empty()
            || self.by_identity.iter().any(|by_id| by_id == held)
            || (self.said.is_some() && learned.iter().any(|before| before == held));
        (is_ours && name != held).then(|| name.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::correlation::canonicalize_entity_value;
    use crate::otlp_codec::{decode_logs_json, KeyValue};
    use crate::resource_entities::{attribute_texts, entities_of_resource};
    use serde_json::json;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    /// What Node's own functions made: see `tests/integration/resource_entities.rs`.
    const NODE: &str = include_str!("../../tests/fixtures/node_inventory_items.json");

    fn sent(resource: &Value) -> TestResult<Vec<KeyValue>> {
        let body = json!({ "resourceLogs": [{ "resource": { "attributes": resource } }] });
        let request = decode_logs_json(body.to_string().as_bytes())?;
        let resource = request.resource_logs.into_iter().next();
        Ok(resource
            .and_then(|logs| logs.resource)
            .map(|resource| resource.attributes)
            .unwrap_or_default())
    }

    /// The entity of `kind` in `texts`, and its names.
    fn named(texts: &BTreeMap<String, String>, kind: &str) -> TestResult<ItemName> {
        let entities = entities_of_resource(texts);
        let entity = entities
            .iter()
            .find(|entity| entity.entity_type.as_str() == kind)
            .ok_or_else(|| format!("no {kind} in {texts:?}"))?;
        Ok(ItemName::of(entity, texts))
    }

    #[test]
    fn a_new_item_is_called_as_node_called_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let mut names = 0;
        let mut other = Vec::new();
        for case in node["resources"].as_array().into_iter().flatten() {
            let texts = attribute_texts(&sent(&case["resource"])?);
            for entity in case["entities"].as_array().into_iter().flatten() {
                let kind = entity["type"].as_str().unwrap_or_default();
                let Some(by_node) = entity["name"].as_str() else {
                    continue;
                };
                let name = named(&texts, kind)?.for_new().to_string();
                // Node wrote the name of a service, a host or a cluster as its identity holds
                // it, in lower case; here it is spelled as it was sent.
                let is_its_identity_s = entity["identity"]
                    .as_object()
                    .is_some_and(|identity| identity.values().any(|value| value == by_node));
                let is_as_node_s = if is_its_identity_s {
                    canonicalize_entity_value(&name) == by_node
                } else {
                    name == by_node
                };
                if !is_as_node_s {
                    other.push(format!(
                        "{kind} is called {name:?}, not {by_node:?}: {case}"
                    ));
                }
                names += 1;
            }
        }
        assert!(other.is_empty(), "{}", other.join("\n"));
        assert!(names > 150, "{names}");
        Ok(())
    }

    #[test]
    fn an_item_that_is_there_is_renamed_as_node_renamed_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let cases = node["renames"].as_array().cloned().unwrap_or_default();
        assert!(cases.len() > 40, "{}", cases.len());
        let mut other = Vec::new();
        for case in &cases {
            let texts: BTreeMap<String, String> =
                serde_json::from_value(case["attributes"].clone())?;
            let name = named(&texts, case["type"].as_str().unwrap_or_default())?;
            let renamed =
                name.for_held(case["held"].as_str().unwrap_or_default(), &case["learned"]);
            if renamed.as_deref() != case["renamed"].as_str() {
                other.push(format!("{renamed:?}: {case}"));
            }
        }
        assert!(other.is_empty(), "{}", other.join("\n"));
        Ok(())
    }

    /// Two agents that spell a service in two ways do not rename it in turn.
    #[test]
    fn a_name_in_the_source_s_spelling_stays() -> TestResult {
        let service = |name: &str| {
            let texts = BTreeMap::from([("service.name".to_string(), name.to_string())]);
            named(&texts, "service")
        };
        let nothing = json!({});
        let renamed = Some("Checkout".to_string());
        assert_eq!(service("Checkout")?.for_held("checkout", &nothing), renamed);
        assert_eq!(service("checkout")?.for_held("Checkout", &nothing), None);
        assert_eq!(service("CHECKOUT")?.for_held("Checkout", &nothing), None);

        // Nor do two that spell the id of a node nobody named.
        let node = |uid: &str| {
            let texts = BTreeMap::from([("k8s.node.uid".to_string(), uid.to_string())]);
            named(&texts, "k8s.node")
        };
        assert_eq!(node("Node-UID-1")?.for_new(), "Node-UID-1");
        let renamed = Some("Node-UID-1".to_string());
        assert_eq!(
            node("Node-UID-1")?.for_held("node-uid-1", &nothing),
            renamed
        );
        assert_eq!(node("NODE-UID-1")?.for_held("Node-UID-1", &nothing), None);
        assert_eq!(node("Node-UID-1")?.for_held("Rack 4", &nothing), None);
        Ok(())
    }

    /// A machine that was made a template goes by the template's name.
    #[test]
    fn a_template_does_not_keep_the_name_it_had_as_a_machine() -> TestResult {
        let texts = BTreeMap::from(
            [
                ("vmware.vcenter.name", "vc-1"),
                ("vcenter.vm_template.id", "5029abcd"),
                ("vcenter.vm_template.name", "Golden"),
            ]
            .map(|(key, value)| (key.to_string(), value.to_string())),
        );
        let learned = json!({ "vcenter.vm.name": "web-01" });
        let name = named(&texts, "vmware.vm")?;
        assert_eq!(
            name.for_held("web-01", &learned),
            Some("Golden".to_string())
        );
        assert_eq!(name.for_held("Billing", &learned), None);
        Ok(())
    }
}
