//! What each entity a resource names is known by: its kind, its identity and its key, as the last
//! Node server made them. Its Inventory item, with the custom fields people filled in, and the
//! rows it sent are found by that key.
//!
//! Node's own functions wrote `node_inventory_items.json`: `TelemetryUtil.getAttributes`,
//! `InventoryItem.extractEntitiesWithRetirements`, `InventoryItemService.deriveDisplayName` and
//! `getGeneratedNameUpdate`, and `inferRelationshipType`.

use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::otlp_codec::{decode_logs_json, KeyValue, ScalarEntityKeys};
use ou_telemetry::resource_entities::{
    attribute_texts, entities_of_resource, extract_resource_entity_keys,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "5b8d1c1e-0d62-4a4e-9a52-0d1f1a4b7c11";

/// What Node stamped on rows and no page or query asks for.
const NOT_STAMPED: [&str; 3] = ["service.instance", "process", "telemetry.sdk"];

#[derive(Deserialize)]
struct Node {
    resources: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    case: String,
    /// The resource's attributes, as OTLP sends them.
    resource: Value,
    entities: Vec<Entity>,
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Entity {
    r#type: String,
    key: String,
    identity: BTreeMap<String, String>,
}

fn attributes(resource: &Value) -> TestResult<Vec<KeyValue>> {
    let body = json!({ "resourceLogs": [{ "resource": { "attributes": resource } }] });
    let request = decode_logs_json(body.to_string().as_bytes())?;
    let resource = request.resource_logs.into_iter().next();
    Ok(resource
        .and_then(|logs| logs.resource)
        .map(|resource| resource.attributes)
        .unwrap_or_default())
}

#[test]
fn a_resource_names_the_entities_node_knew_by_their_keys() -> TestResult {
    let node: Node = serde_json::from_str(include_str!("../fixtures/node_inventory_items.json"))?;
    assert!(node.resources.len() > 120, "{}", node.resources.len());
    let mut wrong = Vec::new();
    let mut kinds = BTreeSet::new();
    for case in &node.resources {
        let expected: BTreeSet<Entity> = case
            .entities
            .iter()
            .filter(|entity| !NOT_STAMPED.contains(&entity.r#type.as_str()))
            .cloned()
            .collect();
        let texts = attribute_texts(&attributes(&case.resource)?);
        let found: BTreeSet<Entity> = entities_of_resource(&texts)
            .into_iter()
            .map(|entity| Entity {
                r#type: entity.entity_type.as_str().to_string(),
                key: entity.key(PROJECT),
                identity: entity.identity,
            })
            .collect();
        if found != expected {
            wrong.push(format!("{}: {found:?}, not {expected:?}", case.case));
        }

        let (keys, columns) = extract_resource_entity_keys(PROJECT, &texts);
        let mut sorted: Vec<String> = expected.iter().map(|entity| entity.key.clone()).collect();
        sorted.sort();
        assert_eq!(keys, sorted, "{}", case.case);
        let of = |kind: &str| {
            expected
                .iter()
                .find(|entity| entity.r#type == kind)
                .map(|entity| entity.key.clone())
                .unwrap_or_default()
        };
        let in_columns = ScalarEntityKeys {
            service_entity_key: of("service"),
            host_entity_key: of("host"),
            k8s_pod_entity_key: of("k8s.pod"),
            k8s_node_entity_key: of("k8s.node"),
            k8s_cluster_entity_key: of("k8s.cluster"),
            container_entity_key: of("container"),
        };
        assert_eq!(columns, in_columns, "{}", case.case);
        kinds.extend(expected.into_iter().map(|entity| entity.r#type));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(kinds.len(), 23, "{kinds:?}");
    Ok(())
}

/// Outer white space is what JavaScript trims: a mark before a name is, another control sign
/// is not.
#[test]
fn a_name_is_the_same_whatever_white_space_is_around_it() {
    let key = |name: &str| {
        let identity = BTreeMap::from([("service.name".to_string(), name.to_string())]);
        entity_key(PROJECT, EntityType::Service, &identity)
    };
    for same in [" web ", "\u{feff}WEB", "Web\u{a0}\n"] {
        assert_eq!(key(same), key("web"), "{same:?}");
    }
    assert_ne!(key("web\u{85}"), key("web"));
}
