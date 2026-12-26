//! What a cloud account's inventory says of a resource beyond its metrics (Node's
//! `Types/Cloud/CloudInventory.ts`, and the inventory's shapes in `CloudConnectorTypes`).
//!
//! An inventory lists every resource of an account the way the cloud's own index lists it -
//! Azure Resource Graph, Google Cloud Asset Inventory, AWS Cloud Control - and keeps four things
//! on each Cloud Resource besides what its metrics say:
//!
//! - its tags (AWS tags, Azure tags, Google Cloud labels), which label and owner rules match;
//! - a few properties: the ones a person reads first, never anything that can hold a secret;
//! - its relationships: what it runs in, is part of, sends traffic to - the account's topology;
//! - its endpoints: the hosts and addresses it answers on.
//!
//! Everything is bounded as it is written ([`normalize_tags`], [`pick_properties`],
//! [`bound_relationships`], [`normalize_endpoints`]): a resource with a thousand tags or a
//! megabyte of configuration costs a row no more than one with a few.

use ou_telemetry::discovery::cloud_monitored::{ListedColumns, MonitoredResource};
use ou_telemetry::inventory::clamp_text;
use ou_telemetry::pipelines::{is_js_whitespace, trim_js};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};

/// The most tags a resource keeps (`CLOUD_TAGS_MAX`).
pub const CLOUD_TAGS_MAX: usize = 50;
/// `CLOUD_TAG_KEY_MAX_LENGTH`.
pub const CLOUD_TAG_KEY_MAX_LENGTH: usize = 128;
/// `CLOUD_TAG_VALUE_MAX_LENGTH`.
pub const CLOUD_TAG_VALUE_MAX_LENGTH: usize = 256;
/// What a resource's properties take at most, as JSON (`CLOUD_PROPERTIES_MAX_BYTES`).
pub const CLOUD_PROPERTIES_MAX_BYTES: usize = 8 * 1024;
/// `CLOUD_PROPERTY_VALUE_MAX_LENGTH`.
pub const CLOUD_PROPERTY_VALUE_MAX_LENGTH: usize = 512;
/// `CLOUD_RELATIONSHIPS_MAX`.
pub const CLOUD_RELATIONSHIPS_MAX: usize = 100;
/// `CLOUD_ENDPOINTS_MAX`.
pub const CLOUD_ENDPOINTS_MAX: usize = 50;
/// The most items of a list property kept.
const PROPERTY_LIST_MAX: usize = 20;
/// The longest a relationship's target type is kept.
const TARGET_TYPE_MAX_LENGTH: usize = 128;
/// The longest a host name is.
const HOST_MAX_LENGTH: usize = 253;

/// How one resource stands to another (`CloudRelationshipKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationshipKind {
    /// It runs in a network: an instance in a subnet or a VPC.
    RunsIn,
    /// It is part of a larger one: an instance of its scaling group.
    PartOf,
    /// Traffic goes on to it: a load balancer to its targets.
    RoutesTo,
    /// A firewall or security group guards it.
    ProtectedBy,
    /// It is attached to another: a disk to a VM.
    AttachedTo,
    /// Messages it cannot process go there: a queue's dead-letter queue.
    DeadLettersTo,
}

impl RelationshipKind {
    /// As it is written.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RunsIn => "runs-in",
            Self::PartOf => "part-of",
            Self::RoutesTo => "routes-to",
            Self::ProtectedBy => "protected-by",
            Self::AttachedTo => "attached-to",
            Self::DeadLettersTo => "dead-letters-to",
        }
    }
}

/// One edge of the topology (`CloudResourceRelationship`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relationship {
    /// How it stands to the other.
    pub kind: RelationshipKind,
    /// The other resource as its cloud names it: an ARN, an ARM id, a full resource name, a
    /// plain network id ("subnet-0abc") or a host name.
    pub target: String,
    /// Its type, when the cloud says.
    pub target_type: Option<String>,
}

impl Relationship {
    /// An edge to `target`, of `target_type` when one is said.
    pub fn new(
        kind: RelationshipKind,
        target: impl Into<String>,
        target_type: Option<&str>,
    ) -> Self {
        Self {
            kind,
            target: target.into(),
            target_type: target_type.map(str::to_string),
        }
    }

    /// As a row keeps it.
    pub fn to_json(&self) -> Value {
        let mut entry = json!({ "kind": self.kind.as_str(), "target": self.target });
        if let Some(target_type) = &self.target_type {
            entry["targetType"] = Value::from(target_type.as_str());
        }
        entry
    }
}

/// One resource an inventory listed (`CloudInventoryItem`).
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryItem {
    /// The resource, identified as its metrics are.
    pub resource: MonitoredResource,
    /// Its name in the cloud, when that is not its identity: a Name tag.
    pub display_name: Option<String>,
    /// Its tags.
    pub tags: BTreeMap<String, String>,
    /// The properties its type keeps.
    pub properties: Map<String, Value>,
    /// Its relationships.
    pub relationships: Vec<Relationship>,
    /// Its endpoints.
    pub endpoints: Vec<String>,
}

impl InventoryItem {
    /// What the listing says of it, as one hash (`getInventoryFingerprint`): its identity's
    /// columns and the four the inventory keeps. Lists are hashed in a fixed order - a cloud may
    /// list the same tags or endpoints in another order next time - so only a real change
    /// changes it. The JSON is Node's `JSON.stringify` of the same object with its keys sorted
    /// (`serde_json`'s maps are sorted), so a row Node listed hashes the same.
    pub fn fingerprint(&self) -> String {
        let mut relationships: Vec<String> = self
            .relationships
            .iter()
            .map(|relationship| {
                format!(
                    "{}|{}|{}",
                    relationship.kind.as_str(),
                    relationship.target,
                    relationship.target_type.as_deref().unwrap_or_default()
                )
            })
            .collect();
        relationships.sort_by(|a, b| utf16_order(a, b));
        let mut endpoints = self.endpoints.clone();
        endpoints.sort_by(|a, b| utf16_order(a, b));
        let canonical = json!({
            "provider": self.resource.provider,
            "resourceType": self.resource.resource_type,
            "providerResourceId": self.resource.provider_resource_id,
            "accountId": self.resource.account_id,
            "region": self.resource.region,
            "resourceGroup": self.resource.resource_group,
            "tags": self.tags,
            "properties": self.properties,
            "relationships": relationships,
            "endpoints": endpoints,
        });
        hex::encode(Sha256::digest(canonical.to_string().as_bytes()))
    }

    /// What the row keeps of it (`inventoryColumnsOf`).
    pub fn listed_columns(&self) -> ListedColumns {
        ListedColumns {
            tags: json!(self.tags),
            properties: Value::Object(self.properties.clone()),
            relationships: Value::Array(
                self.relationships
                    .iter()
                    .map(Relationship::to_json)
                    .collect(),
            ),
            endpoints: json!(self.endpoints),
            fingerprint: self.fingerprint(),
        }
    }
}

/// Order by UTF-16 code units, as JavaScript sorts text.
fn utf16_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// An account an inventory reached, with the name its cloud gives it (`CloudInventoryAccount`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InventoryAccount {
    /// Its id in its cloud.
    pub account_id: String,
    /// An AWS account alias, an Azure subscription's or a project's name.
    pub name: Option<String>,
    /// Whether its own listing went to its end, whatever came of the other accounts'.
    pub complete: bool,
    /// The types the cloud gave no answer for: refused, or failed.
    pub types_not_listed: Vec<String>,
}

/// What one listing read to its last page (`CloudCompleteListing`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompleteListing {
    /// The account.
    pub account_id: String,
    /// The types listed to their last page.
    pub resource_types: Vec<String>,
    /// The Regions they were listed in; every Region when none.
    pub regions: Option<Vec<String>>,
}

/// What an inventory found (`CloudInventoryResult`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryResult {
    /// The accounts it reached.
    pub accounts: Vec<InventoryAccount>,
    /// Every resource it listed.
    pub items: Vec<InventoryItem>,
    /// Per account, the types listed to their last page: a resource of one of them the
    /// connection holds, where they were listed, that the listing lacks is gone.
    pub completely_listed: Vec<CompleteListing>,
    /// What it could not do.
    pub warnings: Vec<String>,
    /// False when its budget stopped it part way.
    pub complete: bool,
}

/// The accounts a listing read in full (`getAccountsListedInFull`): every type it lists,
/// everywhere it lists them.
pub fn accounts_listed_in_full(inventory: &InventoryResult) -> Vec<String> {
    if !inventory.complete {
        return Vec::new();
    }
    let listed: HashSet<String> = inventory
        .completely_listed
        .iter()
        .map(|entry| entry.account_id.to_lowercase())
        .collect();
    inventory
        .accounts
        .iter()
        .map(|account| account.account_id.clone())
        .filter(|account_id| listed.contains(&account_id.to_lowercase()))
        .collect()
}

/// Whether a held row is gone, by what the listing read in full (`isGoneFromListing`): a row
/// of one of an account's types listed to the last page - in the Region it is in, when the
/// listing names Regions - that the listing does not have.
pub fn is_gone_from_listing(
    account_id: &str,
    resource_type: &str,
    region: &str,
    completely_listed: &[CompleteListing],
) -> bool {
    let account = account_id.to_lowercase();
    let resource_type = resource_type.to_lowercase();
    let region = region.to_lowercase();
    completely_listed.iter().any(|entry| {
        entry.account_id.to_lowercase() == account
            && entry
                .resource_types
                .iter()
                .any(|listed| listed.to_lowercase() == resource_type)
            && entry
                .regions
                .as_ref()
                .is_none_or(|regions| regions.iter().any(|listed| listed.to_lowercase() == region))
    })
}

/// A JSON number as JavaScript's `String(number)` writes it.
pub fn js_number_text(number: &serde_json::Number) -> String {
    if let Some(whole) = number.as_i64() {
        return whole.to_string();
    }
    if let Some(whole) = number.as_u64() {
        return whole.to_string();
    }
    let value = number.as_f64().unwrap_or(f64::NAN);
    if value.is_finite() && value.fract() == 0.0 && value.abs() < 1e21 {
        // A whole number written with a point ("1.0") reads as JavaScript writes it: "1".
        return format!("{value:.0}");
    }
    value.to_string()
}

/// A value as text (`asText`): text trimmed, numbers and booleans as written, else "".
pub fn as_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => trim_js(text).to_string(),
        Some(Value::Number(number)) => js_number_text(number),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

/// The value at a dotted path ("Endpoint.Address"), or none (`readCloudPath`).
pub fn read_path<'a>(source: &'a Value, path: &str) -> Option<&'a Value> {
    let mut current = source;
    for part in path.split('.') {
        current = current.as_object()?.get(part)?;
    }
    Some(current)
}

/// The length JavaScript gives a text: its UTF-16 code units.
pub fn js_length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// Tags as one flat map, whichever shape the cloud wrote them in - AWS's `[{ Key, Value }]`
/// list, Azure's and Google Cloud's `{ key: value }` map - with at most [`CLOUD_TAGS_MAX`]
/// entries, keys and values clamped, empty keys dropped and the first spelling of a repeated
/// key kept (`normalizeCloudTags`). AWS's own `aws:` tags are kept: they say which stack
/// declares the resource.
pub fn normalize_tags(raw: Option<&Value>) -> BTreeMap<String, String> {
    let mut tags: BTreeMap<String, String> = BTreeMap::new();
    let mut add = |key: Option<&Value>, value: Option<&Value>| {
        if tags.len() >= CLOUD_TAGS_MAX {
            return;
        }
        let name = clamp_text(&as_text(key), CLOUD_TAG_KEY_MAX_LENGTH);
        if name.is_empty() || tags.contains_key(&name) {
            return;
        }
        tags.insert(
            name,
            clamp_text(&as_text(value), CLOUD_TAG_VALUE_MAX_LENGTH),
        );
    };
    // `a ?? b`: the first that is said.
    let said = |record: &Map<String, Value>, first: &str, second: &str| -> Option<Value> {
        record
            .get(first)
            .filter(|value| !value.is_null())
            .or_else(|| record.get(second))
            .cloned()
    };
    match raw {
        Some(Value::Array(entries)) => {
            for entry in entries {
                if let Some(record) = entry.as_object() {
                    add(
                        said(record, "Key", "key").as_ref(),
                        said(record, "Value", "value").as_ref(),
                    );
                }
            }
        }
        Some(Value::Object(map)) => {
            for (key, value) in map {
                add(Some(&Value::from(key.as_str())), Some(value));
            }
        }
        _ => {}
    }
    tags
}

/// The tags kept on a row, read back (`readCloudTags`).
pub fn read_tags(value: Option<&Value>) -> BTreeMap<String, String> {
    match value {
        Some(Value::Object(_)) => normalize_tags(value),
        _ => BTreeMap::new(),
    }
}

/// A property value fit to keep (`keepableValue`): text clamped, numbers and booleans as they
/// are, a list of short values kept (twenty at most), anything else left out.
fn keepable_value(value: Option<&Value>) -> Option<Value> {
    match value? {
        Value::String(text) => {
            let text = trim_js(text);
            (!text.is_empty())
                .then(|| Value::from(clamp_text(text, CLOUD_PROPERTY_VALUE_MAX_LENGTH)))
        }
        Value::Number(number) => Some(Value::Number(number.clone())),
        Value::Bool(flag) => Some(Value::Bool(*flag)),
        Value::Array(items) => {
            let kept: Vec<Value> = items
                .iter()
                .take(PROPERTY_LIST_MAX)
                .filter(|item| !matches!(item, Value::Object(_) | Value::Array(_) | Value::Null))
                .filter_map(|item| keepable_value(Some(item)))
                .collect();
            (!kept.is_empty()).then_some(Value::Array(kept))
        }
        _ => None,
    }
}

/// The properties a resource keeps (`pickCloudProperties`): only the dotted paths its type
/// names, each written under its path, and only while the whole stays under
/// [`CLOUD_PROPERTIES_MAX_BYTES`]. A type names no path that can hold a secret.
pub fn pick_properties(source: &Value, paths: &[&str]) -> Map<String, Value> {
    let mut kept = Map::new();
    let mut size = 2;
    for path in paths {
        let Some(value) = keepable_value(read_path(source, path)) else {
            continue;
        };
        let entry_size = js_length(path) + js_length(&value.to_string()) + 4;
        if size + entry_size > CLOUD_PROPERTIES_MAX_BYTES {
            break;
        }
        kept.insert((*path).to_string(), value);
        size += entry_size;
    }
    kept
}

/// Relationships as they are kept (`boundCloudRelationships`): a target each, no two alike, at
/// most [`CLOUD_RELATIONSHIPS_MAX`].
pub fn bound_relationships(relationships: &[Relationship]) -> Vec<Relationship> {
    let mut kept: Vec<Relationship> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for relationship in relationships {
        if kept.len() >= CLOUD_RELATIONSHIPS_MAX {
            break;
        }
        let target = clamp_text(
            trim_js(&relationship.target),
            CLOUD_PROPERTY_VALUE_MAX_LENGTH,
        );
        if target.is_empty() {
            continue;
        }
        if !seen.insert(format!(
            "{}|{}",
            relationship.kind.as_str(),
            target.to_lowercase()
        )) {
            continue;
        }
        let target_type = relationship
            .target_type
            .as_deref()
            .map(trim_js)
            .filter(|target_type| !target_type.is_empty())
            .map(|target_type| clamp_text(target_type, TARGET_TYPE_MAX_LENGTH));
        kept.push(Relationship {
            kind: relationship.kind,
            target,
            target_type,
        });
    }
    kept
}

/// A host name as it is compared (`normalizeCloudHost`): lower case, without a scheme, a path, a
/// port or the root's trailing dot ("https://Shop.example.com:443/x" -> "shop.example.com"). An
/// IPv6 address keeps its brackets' contents. "" for anything that is not a host.
pub fn normalize_host(value: Option<&Value>) -> String {
    let mut text = as_text(value).to_lowercase();
    if text.is_empty() {
        return String::new();
    }
    if let Some(scheme) = text.find("://") {
        text = text[scheme + 3..].to_string();
    }
    for separator in ['/', '?', '#'] {
        if let Some(index) = text.find(separator) {
            text.truncate(index);
        }
    }
    if let Some(at) = text.rfind('@') {
        text = text[at + 1..].to_string();
    }
    if let Some(rest) = text.strip_prefix('[') {
        return match rest.find(']') {
            Some(close) if close > 0 => rest[..close].to_string(),
            _ => String::new(),
        };
    }
    // One colon is a port; more is an IPv6 address written bare.
    if let Some(colon) = text.find(':') {
        if !text[colon + 1..].contains(':') {
            text.truncate(colon);
        }
    }
    while text.ends_with('.') {
        text.pop();
    }
    if js_length(&text) > HOST_MAX_LENGTH || text.chars().any(is_js_whitespace) {
        return String::new();
    }
    text
}

/// Endpoints as they are kept (`normalizeCloudEndpoints`): normalized hosts, no repeats, at most
/// [`CLOUD_ENDPOINTS_MAX`].
pub fn normalize_endpoints<'a>(values: impl IntoIterator<Item = Option<&'a Value>>) -> Vec<String> {
    let mut endpoints: Vec<String> = Vec::new();
    for value in values {
        if endpoints.len() >= CLOUD_ENDPOINTS_MAX {
            break;
        }
        let host = normalize_host(value);
        if !host.is_empty() && !endpoints.contains(&host) {
            endpoints.push(host);
        }
    }
    endpoints
}

/// Whether two tag maps say the same (`sameTags`).
pub fn same_tags(one: &BTreeMap<String, String>, other: &BTreeMap<String, String>) -> bool {
    one == other
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's `Types/Cloud/CloudInventory.ts` made of what clouds list (at `9d77202ce4e`,
    /// by a script run against it).
    const NODE: &str = include_str!("fixtures/node_cloud_inventory.json");

    fn kind_of(text: &str) -> Option<RelationshipKind> {
        [
            RelationshipKind::RunsIn,
            RelationshipKind::PartOf,
            RelationshipKind::RoutesTo,
            RelationshipKind::ProtectedBy,
            RelationshipKind::AttachedTo,
            RelationshipKind::DeadLettersTo,
        ]
        .into_iter()
        .find(|kind| kind.as_str() == text)
    }

    #[test]
    fn tags_are_kept_as_node_kept_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in node["tags"].as_array().ok_or("no tag cases")? {
            let kept = normalize_tags(Some(&case[0]));
            assert_eq!(json!(kept), case[1], "{}", case[0]);
        }
        Ok(())
    }

    #[test]
    fn properties_are_picked_as_node_picked_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in node["properties"].as_array().ok_or("no property cases")? {
            let paths: Vec<&str> = case[1]
                .as_array()
                .ok_or("no paths")?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            assert_eq!(Value::Object(pick_properties(&case[0], &paths)), case[2]);
        }
        Ok(())
    }

    #[test]
    fn relationships_are_bounded_as_node_bounded_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in node["relationships"].as_array().ok_or("no cases")? {
            // Node's input may hold a kind no relationship has: it is never made here.
            let given: Vec<Relationship> = case[0]
                .as_array()
                .ok_or("no relationships")?
                .iter()
                .filter_map(|entry| {
                    Some(Relationship {
                        kind: kind_of(entry["kind"].as_str()?)?,
                        target: as_text(entry.get("target")),
                        target_type: entry
                            .get("targetType")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                    })
                })
                .collect();
            let kept: Vec<Value> = bound_relationships(&given)
                .iter()
                .map(Relationship::to_json)
                .collect();
            assert_eq!(Value::Array(kept), case[1]);
        }
        Ok(())
    }

    #[test]
    fn hosts_and_endpoints_read_as_node_read_them() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        for case in node["hosts"].as_array().ok_or("no hosts")? {
            assert_eq!(
                normalize_host(Some(&case[0])),
                case[1].as_str().unwrap_or("?"),
                "{}",
                case[0]
            );
        }
        for case in node["endpoints"].as_array().ok_or("no endpoints")? {
            let values = case[0].as_array().ok_or("no values")?;
            assert_eq!(json!(normalize_endpoints(values.iter().map(Some))), case[1]);
        }
        Ok(())
    }

    #[test]
    fn an_account_is_listed_in_full_only_when_the_listing_finished() {
        let mut inventory = InventoryResult {
            accounts: vec![
                InventoryAccount {
                    account_id: "Sub-1".to_string(),
                    ..InventoryAccount::default()
                },
                InventoryAccount {
                    account_id: "sub-2".to_string(),
                    name: Some("Two".to_string()),
                    ..InventoryAccount::default()
                },
            ],
            completely_listed: vec![CompleteListing {
                account_id: "sub-1".to_string(),
                resource_types: vec!["T".to_string()],
                regions: None,
            }],
            complete: true,
            ..InventoryResult::default()
        };
        assert_eq!(
            accounts_listed_in_full(&inventory),
            vec!["Sub-1".to_string()]
        );
        inventory.complete = false;
        assert!(accounts_listed_in_full(&inventory).is_empty());
    }

    #[test]
    fn a_row_is_gone_only_where_its_type_was_listed_in_full() {
        let listed = vec![
            CompleteListing {
                account_id: "111".to_string(),
                resource_types: vec!["AWS::EC2::VPC".to_string()],
                regions: Some(vec!["us-east-1".to_string()]),
            },
            CompleteListing {
                account_id: "sub".to_string(),
                resource_types: vec!["Microsoft.Network/networkSecurityGroups".to_string()],
                regions: None,
            },
        ];
        assert!(is_gone_from_listing(
            "111",
            "aws::ec2::vpc",
            "US-EAST-1",
            &listed
        ));
        assert!(!is_gone_from_listing(
            "111",
            "AWS::EC2::VPC",
            "eu-west-1",
            &listed
        ));
        assert!(!is_gone_from_listing(
            "111",
            "AWS::EC2::Subnet",
            "us-east-1",
            &listed
        ));
        assert!(!is_gone_from_listing(
            "222",
            "AWS::EC2::VPC",
            "us-east-1",
            &listed
        ));
        assert!(is_gone_from_listing(
            "SUB",
            "Microsoft.Network/networkSecurityGroups",
            "anywhere",
            &listed
        ));
    }

    #[test]
    fn a_number_reads_as_javascript_writes_it() -> TestResult {
        for (json_text, said) in [
            ("1", "1"),
            ("1.0", "1"),
            ("1.5", "1.5"),
            ("-3", "-3"),
            ("0.25", "0.25"),
        ] {
            let value: Value = serde_json::from_str(json_text)?;
            assert_eq!(as_text(Some(&value)), said);
        }
        Ok(())
    }
}
