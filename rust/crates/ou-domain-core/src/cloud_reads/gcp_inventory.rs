//! A Google Cloud connection's inventory (Node's `Gcp/GcpInventory.ts` and
//! `GcpCloudConnector.readInventory`): every asset of the inventory's types in each project, from
//! Cloud Asset Inventory, signed in as the connection's service account with the Cloud Asset
//! Viewer role, and each project's name from Resource Manager.
//!
//! Each asset is given the identity its Cloud Monitoring metrics give it - the monitored
//! resource's type and identity labels, run through the metrics ingest's resolver - so a listed VM
//! and the VM whose CPU the metrics read are one row. A VPC network, which has no metrics, gets
//! an identity of the same shape from its name.
//!
//! Only the fields each type names are kept: an instance's metadata (its startup script), a
//! function's environment and a database's settings flags never leave Google Cloud.

use super::inventory::{
    bound_relationships, normalize_endpoints, normalize_tags, pick_properties, read_path,
    CompleteListing, InventoryAccount, InventoryItem, InventoryResult, Relationship,
    RelationshipKind,
};
use crate::cloud_costs::gcp::{
    encode, is_organization, named_projects, read_key, request, sign_in,
};
use crate::cloud_costs::records::{
    order_least_recently_read, organization_limit_warning, ReadBudget, ReadError,
};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_telemetry::pipelines::trim_js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Assets of one page (`PAGE_SIZE`), and pages of one listing at most (`MAX_PAGES`).
const PAGE_SIZE: usize = 1000;
const MAX_PAGES: usize = 20;
/// The most projects one connection names (`GCP_MAX_PROJECTS`).
pub const GCP_MAX_PROJECTS: usize = 20;
const ASSET_API: &str = "cloudasset.googleapis.com";
const RESOURCE_MANAGER_API: &str = "cloudresourcemanager.googleapis.com";

/// The type a VPC network, which has no metrics, is kept as (`GCP_NETWORK_TYPE`).
pub const GCP_NETWORK_TYPE: &str = "compute.googleapis.com/Network";
/// A network's subnets, one per region (`GCP_SUBNETWORK_TYPE`).
pub const GCP_SUBNETWORK_TYPE: &str = "compute.googleapis.com/Subnetwork";
/// The firewall rules that guard a network (`GCP_FIREWALL_TYPE`).
pub const GCP_FIREWALL_TYPE: &str = "compute.googleapis.com/Firewall";
const GCP_INSTANCE_TYPE: &str = "compute.googleapis.com/Instance";
/// An Application Load Balancer's URL map (`GCP_URL_MAP_TYPE`).
pub const GCP_URL_MAP_TYPE: &str = "compute.googleapis.com/UrlMap";
/// `GCP_BACKEND_SERVICE_TYPE`.
pub const GCP_BACKEND_SERVICE_TYPE: &str = "compute.googleapis.com/BackendService";
/// `GCP_REGION_BACKEND_SERVICE_TYPE`: kept as a backend service.
pub const GCP_REGION_BACKEND_SERVICE_TYPE: &str = "compute.googleapis.com/RegionBackendService";
/// A load balancer's address (`GCP_FORWARDING_RULE_TYPE`).
pub const GCP_FORWARDING_RULE_TYPE: &str = "compute.googleapis.com/ForwardingRule";
/// `GCP_GLOBAL_FORWARDING_RULE_TYPE`: kept as a forwarding rule.
pub const GCP_GLOBAL_FORWARDING_RULE_TYPE: &str = "compute.googleapis.com/GlobalForwardingRule";
/// A GKE cluster, listed with no metrics of its own (`GCP_GKE_CLUSTER_TYPE`).
pub const GCP_GKE_CLUSTER_TYPE: &str = "container.googleapis.com/Cluster";
/// A Cloud Armor security policy (`CLOUD_ARMOR_POLICY_ASSET_TYPE`).
pub const CLOUD_ARMOR_POLICY_ASSET_TYPE: &str = "compute.googleapis.com/SecurityPolicy";
const BACKEND_BUCKET_TYPE: &str = "compute.googleapis.com/BackendBucket";

/// Types listed only to draw the edges between others, never kept: a target proxy, which joins a
/// forwarding rule to its URL map or backend service (`GCP_LOOKUP_ASSET_TYPES`).
pub const GCP_LOOKUP_ASSET_TYPES: [&str; 4] = [
    "compute.googleapis.com/TargetHttpProxy",
    "compute.googleapis.com/TargetHttpsProxy",
    "compute.googleapis.com/TargetSslProxy",
    "compute.googleapis.com/TargetTcpProxy",
];

/// One asset Cloud Asset listed (`GcpAsset`).
#[derive(Debug, Clone, PartialEq)]
pub struct GcpAsset {
    /// Its full resource name.
    pub name: String,
    /// Its asset type.
    pub asset_type: String,
    /// Where it is.
    pub location: String,
    /// What it is, as its API describes it.
    pub data: Value,
}

/// What the types read of the whole project (`GcpInventoryContext`).
#[derive(Debug, Clone, Default)]
pub struct GcpContext {
    /// The project.
    pub project_id: String,
    /// Each URL map's load-balancing scheme, by its full name in lower case.
    pub url_map_schemes: HashMap<String, String>,
}

type Labels = fn(&GcpAsset, &GcpContext) -> Option<Vec<(&'static str, String)>>;
/// Properties worked out of an asset's data.
type Derived = fn(&GcpAsset) -> Map<String, Value>;

/// One type the inventory keeps (`GcpInventoryType`).
struct GcpType {
    asset_type: &'static str,
    /// For an asset type kept as more than one resource type, whether this one is the asset's.
    matches: Option<fn(&GcpAsset, &GcpContext) -> bool>,
    /// The type a resource with no metrics is kept as, when not its asset type.
    resource_type: Option<&'static str>,
    /// The Cloud Monitoring monitored-resource type its metrics name.
    monitored_type: Option<&'static str>,
    labels: Option<Labels>,
    properties: &'static [&'static str],
    /// Where its labels are, when not under `labels`.
    labels_field: Option<&'static str>,
    derived: Option<Derived>,
    relationships: Option<fn(&GcpAsset) -> Vec<Relationship>>,
    endpoints: Option<fn(&GcpAsset) -> Vec<Value>>,
}

const NO_TYPE: GcpType = GcpType {
    asset_type: "",
    matches: None,
    resource_type: None,
    monitored_type: None,
    labels: None,
    properties: &[],
    labels_field: None,
    derived: None,
    relationships: None,
    endpoints: None,
};

fn tail(value: &str) -> String {
    match value.rfind('/') {
        Some(slash) if slash < value.len() - 1 => value[slash + 1..].to_string(),
        _ => value.to_string(),
    }
}

/// Text at a dotted path: text trimmed, a number as written (`textAt`).
fn text_at(data: &Value, path: &str) -> String {
    match read_path(data, path) {
        Some(Value::String(text)) => trim_js(text).to_string(),
        Some(Value::Number(number)) => super::inventory::js_number_text(number),
        _ => String::new(),
    }
}

/// `readText`: text as it is, else "".
fn read_text(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_default()
}

fn read_array(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// A Compute API URL as the full resource name Cloud Asset writes (`computeUrlToFullName`).
pub fn compute_url_to_full_name(url: &str) -> String {
    let marker = "/compute/v1/";
    match url.find(marker) {
        Some(index) => format!("//compute.googleapis.com/{}", &url[index + marker.len()..]),
        None if url.starts_with("projects/") => format!("//compute.googleapis.com/{url}"),
        None if url.starts_with("//") => url.to_string(),
        None => String::new(),
    }
}

fn runs_in(target: String, target_type: &str) -> Relationship {
    Relationship::new(RelationshipKind::RunsIn, target, Some(target_type))
}

fn network_relationships(asset: &GcpAsset) -> Vec<Relationship> {
    let mut relationships = Vec::new();
    for network_interface in read_array(asset.data.get("networkInterfaces")) {
        let network = compute_url_to_full_name(&read_text(network_interface.get("network")));
        let subnetwork = compute_url_to_full_name(&read_text(network_interface.get("subnetwork")));
        // Its subnet first: the topology puts a resource under the first thing it runs in.
        if !subnetwork.is_empty() {
            relationships.push(runs_in(subnetwork, GCP_SUBNETWORK_TYPE));
        }
        if !network.is_empty() {
            relationships.push(runs_in(network, GCP_NETWORK_TYPE));
        }
    }
    relationships
}

fn instance_addresses(asset: &GcpAsset) -> Vec<Value> {
    let mut addresses = Vec::new();
    for network_interface in read_array(asset.data.get("networkInterfaces")) {
        addresses.push(
            network_interface
                .get("networkIP")
                .cloned()
                .unwrap_or(Value::Null),
        );
        for access in read_array(network_interface.get("accessConfigs")) {
            addresses.push(access.get("natIP").cloned().unwrap_or(Value::Null));
        }
    }
    addresses
}

/// "projects/p/locations/us-central1/functions/f" -> "us-central1" (`locationOf`).
fn location_of(asset: &GcpAsset) -> String {
    let name = text_at(&asset.data, "name");
    let marker = "/locations/";
    match name.find(marker) {
        Some(index) => {
            let rest = &name[index + marker.len()..];
            rest.split('/').next().unwrap_or_default().to_string()
        }
        None => asset.location.clone(),
    }
}

/// A zone's region ("us-central1-a" -> "us-central1"); a region as it is (`gcpZoneRegion`):
/// `^([a-z]+-[a-z]+\d+)-[a-z]$`.
pub fn gcp_zone_region(location: &str) -> String {
    let Some((region, zone)) = location.rsplit_once('-') else {
        return location.to_string();
    };
    let is_zone = zone.len() == 1 && zone.bytes().all(|b| b.is_ascii_lowercase());
    let is_region = region.split_once('-').is_some_and(|(area, place)| {
        let letters = place.trim_end_matches(|c: char| c.is_ascii_digit());
        !area.is_empty()
            && area.bytes().all(|b| b.is_ascii_lowercase())
            && !letters.is_empty()
            && letters.bytes().all(|b| b.is_ascii_lowercase())
            && letters.len() < place.len()
    });
    if is_zone && is_region {
        region.to_string()
    } else {
        location.to_string()
    }
}

/// The region a regional asset is in, or "global" (`gcpAssetRegion`).
pub fn gcp_asset_region(asset: &GcpAsset) -> String {
    let region = tail(&text_at(&asset.data, "region"));
    if !region.is_empty() {
        return region.to_lowercase();
    }
    let location = trim_js(&asset.location).to_lowercase();
    if location.is_empty() {
        "global".to_string()
    } else {
        location
    }
}

/// A firewall rule's ports as people read them: ["tcp:22,443", "icmp"] (`firewallPorts`).
fn firewall_ports(data: &Value, field: &str) -> Vec<String> {
    read_array(data.get(field))
        .iter()
        .map(|rule| {
            let protocol = read_text(rule.get("IPProtocol"));
            let ports: Vec<String> = read_array(rule.get("ports"))
                .iter()
                .map(|port| read_text(Some(port)))
                .filter(|port| !port.is_empty())
                .collect();
            if !protocol.is_empty() && !ports.is_empty() {
                format!("{protocol}:{}", ports.join(","))
            } else {
                protocol
            }
        })
        .filter(|line| !line.is_empty())
        .collect()
}

/// The network a subnet or a firewall rule is in (`inNetwork`).
fn in_network(asset: &GcpAsset) -> Vec<Relationship> {
    let network = compute_url_to_full_name(&text_at(&asset.data, "network"));
    if network.is_empty() {
        Vec::new()
    } else {
        vec![runs_in(network, GCP_NETWORK_TYPE)]
    }
}

/// The type of a Compute resource its full name names, by its collection (`computeTypeOf`).
pub fn compute_type_of(full_name: &str) -> Option<&'static str> {
    let parts: Vec<&str> = full_name.split('/').collect();
    let collection = parts
        .len()
        .checked_sub(2)
        .and_then(|index| parts.get(index))?;
    Some(match *collection {
        "backendServices" => GCP_BACKEND_SERVICE_TYPE,
        "backendBuckets" => BACKEND_BUCKET_TYPE,
        "instanceGroups" => "compute.googleapis.com/InstanceGroup",
        "networkEndpointGroups" => "compute.googleapis.com/NetworkEndpointGroup",
        "targetPools" => "compute.googleapis.com/TargetPool",
        "targetInstances" => "compute.googleapis.com/TargetInstance",
        "urlMaps" => GCP_URL_MAP_TYPE,
        _ => return None,
    })
}

/// Every backend a URL map routes to, its default first, each once (`urlMapServices`).
fn url_map_services(data: &Value) -> Vec<String> {
    let mut services = vec![read_text(data.get("defaultService"))];
    for matcher in read_array(data.get("pathMatchers")) {
        services.push(read_text(matcher.get("defaultService")));
        for rule in read_array(matcher.get("pathRules")) {
            services.push(read_text(rule.get("service")));
        }
        for rule in read_array(matcher.get("routeRules")) {
            services.push(read_text(rule.get("service")));
        }
    }
    let mut unique: Vec<String> = Vec::new();
    for service in services
        .iter()
        .map(|service| compute_url_to_full_name(service))
    {
        if !service.is_empty() && !unique.contains(&service) {
            unique.push(service);
        }
    }
    unique
}

fn url_map_routes(asset: &GcpAsset) -> Vec<Relationship> {
    url_map_services(&asset.data)
        .into_iter()
        .map(|service| {
            let target_type = compute_type_of(&service);
            Relationship::new(RelationshipKind::RoutesTo, service, target_type)
        })
        .collect()
}

/// The host names a URL map answers for: its host rules' hosts, but "*" (`urlMapHosts`).
fn url_map_hosts(asset: &GcpAsset) -> Vec<String> {
    let mut hosts = Vec::new();
    for rule in read_array(asset.data.get("hostRules")) {
        for host in read_array(rule.get("hosts")) {
            let text = read_text(Some(host));
            if !text.is_empty() && !text.contains('*') {
                hosts.push(text);
            }
        }
    }
    hosts
}

fn url_map_host_values(asset: &GcpAsset) -> Vec<Value> {
    url_map_hosts(asset).into_iter().map(Value::from).collect()
}

fn url_map_scheme(asset: &GcpAsset, context: &GcpContext) -> String {
    context
        .url_map_schemes
        .get(&asset.name.to_lowercase())
        .cloned()
        .unwrap_or_default()
}

/// Each URL map's load-balancing scheme, from the backend its default route sends to
/// (`buildGcpInventoryContext`).
pub fn build_context(project_id: &str, assets: &[GcpAsset]) -> GcpContext {
    let service_schemes: HashMap<String, String> = assets
        .iter()
        .filter(|asset| {
            asset.asset_type == GCP_BACKEND_SERVICE_TYPE
                || asset.asset_type == GCP_REGION_BACKEND_SERVICE_TYPE
        })
        .map(|asset| {
            (
                asset.name.to_lowercase(),
                text_at(&asset.data, "loadBalancingScheme").to_uppercase(),
            )
        })
        .collect();
    let mut url_map_schemes = HashMap::new();
    for asset in assets
        .iter()
        .filter(|asset| asset.asset_type == GCP_URL_MAP_TYPE)
    {
        let Some(service) = url_map_services(&asset.data).into_iter().next() else {
            continue;
        };
        let scheme = if compute_type_of(&service) == Some(BACKEND_BUCKET_TYPE) {
            "EXTERNAL".to_string()
        } else {
            service_schemes
                .get(&service.to_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        if !scheme.is_empty() {
            url_map_schemes.insert(asset.name.to_lowercase(), scheme);
        }
    }
    GcpContext {
        project_id: project_id.to_string(),
        url_map_schemes,
    }
}

const URL_MAP_PROPERTIES: &[&str] = &["hosts", "defaultBackend"];

fn url_map_derived(asset: &GcpAsset) -> Map<String, Value> {
    let mut derived = Map::new();
    derived.insert("hosts".to_string(), json!(url_map_hosts(asset)));
    derived.insert(
        "defaultBackend".to_string(),
        Value::from(tail(
            url_map_services(&asset.data)
                .first()
                .map_or("", String::as_str),
        )),
    );
    derived
}

/// What a backend service sends to: its instance groups and endpoint groups.
fn backend_service_routes(asset: &GcpAsset) -> Vec<Relationship> {
    let mut relationships: Vec<Relationship> = read_array(asset.data.get("backends"))
        .iter()
        .map(|backend| compute_url_to_full_name(&read_text(backend.get("group"))))
        .filter(|group| !group.is_empty())
        .map(|group| {
            let target_type = compute_type_of(&group);
            Relationship::new(RelationshipKind::RoutesTo, group, target_type)
        })
        .collect();
    relationships.extend(in_network(asset));
    relationships
}

/// The network and subnet an internal forwarding rule's address is in.
fn forwarding_rule_network(asset: &GcpAsset) -> Vec<Relationship> {
    let subnetwork = compute_url_to_full_name(&text_at(&asset.data, "subnetwork"));
    let mut relationships = Vec::new();
    if !subnetwork.is_empty() {
        relationships.push(runs_in(subnetwork, GCP_SUBNETWORK_TYPE));
    }
    relationships.extend(in_network(asset));
    relationships
}

fn forwarding_rule_address(asset: &GcpAsset) -> Vec<Value> {
    vec![asset.data.get("IPAddress").cloned().unwrap_or(Value::Null)]
}

const BACKEND_SERVICE_PROPERTIES: &[&str] = &[
    "loadBalancingScheme",
    "protocol",
    "port",
    "portName",
    "timeoutSec",
    "sessionAffinity",
    "localityLbPolicy",
    "enableCDN",
];

const FORWARDING_RULE_PROPERTIES: &[&str] = &[
    "IPAddress",
    "IPProtocol",
    "portRange",
    "ports",
    "allPorts",
    "loadBalancingScheme",
    "networkTier",
];

fn labels_of(pairs: Vec<(&'static str, String)>) -> Option<Vec<(&'static str, String)>> {
    Some(pairs)
}

fn instance_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let id = text_at(&asset.data, "id");
    let zone = Some(tail(&text_at(&asset.data, "zone")))
        .filter(|zone| !zone.is_empty())
        .unwrap_or_else(|| asset.location.clone());
    if id.is_empty() || zone.is_empty() {
        return None;
    }
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("zone", zone),
        ("instance_id", id),
        ("name", text_at(&asset.data, "name")),
    ])
}

fn sql_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&asset.data, "name");
    if name.is_empty() {
        return None;
    }
    let region = Some(text_at(&asset.data, "region"))
        .filter(|region| !region.is_empty())
        .unwrap_or_else(|| asset.location.clone());
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("database_id", format!("{}:{name}", context.project_id)),
        ("region", region),
    ])
}

fn bucket_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&asset.data, "name");
    if name.is_empty() {
        return None;
    }
    let location = Some(text_at(&asset.data, "location"))
        .filter(|location| !location.is_empty())
        .unwrap_or_else(|| asset.location.clone())
        .to_lowercase();
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("bucket_name", name),
        ("location", location),
    ])
}

fn run_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = Some(text_at(&asset.data, "metadata.name"))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| tail(&text_at(&asset.data, "name")));
    let location = location_of(asset);
    if name.is_empty() || location.is_empty() {
        return None;
    }
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("location", location),
        ("service_name", name),
    ])
}

fn function_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = tail(&text_at(&asset.data, "name"));
    let region = location_of(asset);
    if name.is_empty() || region.is_empty() {
        return None;
    }
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("region", region),
        ("function_name", name),
    ])
}

fn redis_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = tail(&text_at(&asset.data, "name"));
    let region = location_of(asset);
    if name.is_empty() || region.is_empty() {
        return None;
    }
    labels_of(vec![
        ("project_id", context.project_id.clone()),
        ("region", region),
        ("instance_id", name),
    ])
}

fn named_label(
    label: &'static str,
) -> impl Fn(&GcpAsset, &GcpContext) -> Option<Vec<(&'static str, String)>> {
    move |asset, context| {
        let name = tail(&text_at(&asset.data, "name"));
        (!name.is_empty()).then(|| vec![("project_id", context.project_id.clone()), (label, name)])
    }
}

fn spanner_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    named_label("instance_id")(asset, context)
}

fn topic_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    named_label("topic_id")(asset, context)
}

fn subscription_labels(
    asset: &GcpAsset,
    context: &GcpContext,
) -> Option<Vec<(&'static str, String)>> {
    named_label("subscription_id")(asset, context)
}

fn url_map_labels(asset: &GcpAsset, context: &GcpContext) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&asset.data, "name");
    (!name.is_empty()).then(|| {
        vec![
            ("project_id", context.project_id.clone()),
            ("url_map_name", name),
        ]
    })
}

fn regional_url_map_labels(
    asset: &GcpAsset,
    context: &GcpContext,
) -> Option<Vec<(&'static str, String)>> {
    let name = text_at(&asset.data, "name");
    (!name.is_empty()).then(|| {
        vec![
            ("project_id", context.project_id.clone()),
            ("region", gcp_asset_region(asset)),
            ("url_map_name", name),
        ]
    })
}

fn sql_endpoints(asset: &GcpAsset) -> Vec<Value> {
    let mut endpoints = vec![asset.data.get("dnsName").cloned().unwrap_or(Value::Null)];
    endpoints.extend(
        read_array(asset.data.get("ipAddresses"))
            .iter()
            .map(|address| address.get("ipAddress").cloned().unwrap_or(Value::Null)),
    );
    endpoints
}

fn at(asset: &GcpAsset, path: &str) -> Value {
    read_path(&asset.data, path).cloned().unwrap_or(Value::Null)
}

fn run_endpoints(asset: &GcpAsset) -> Vec<Value> {
    let mut endpoints = vec![at(asset, "status.url"), at(asset, "uri")];
    endpoints.extend(read_array(asset.data.get("urls")).iter().cloned());
    endpoints
}

fn function_v1_endpoints(asset: &GcpAsset) -> Vec<Value> {
    vec![at(asset, "httpsTrigger.url")]
}

fn function_v2_endpoints(asset: &GcpAsset) -> Vec<Value> {
    vec![at(asset, "serviceConfig.uri"), at(asset, "url")]
}

fn redis_endpoints(asset: &GcpAsset) -> Vec<Value> {
    vec![at(asset, "host")]
}

fn subscription_relationships(asset: &GcpAsset) -> Vec<Relationship> {
    let dead_letter = text_at(&asset.data, "deadLetterPolicy.deadLetterTopic");
    if dead_letter.is_empty() {
        return Vec::new();
    }
    vec![Relationship::new(
        RelationshipKind::DeadLettersTo,
        format!("//pubsub.googleapis.com/{dead_letter}"),
        Some("pubsub_topic"),
    )]
}

fn firewall_derived(asset: &GcpAsset) -> Map<String, Value> {
    let mut derived = Map::new();
    derived.insert(
        "allowed".to_string(),
        json!(firewall_ports(&asset.data, "allowed")),
    );
    derived.insert(
        "denied".to_string(),
        json!(firewall_ports(&asset.data, "denied")),
    );
    derived
}

fn global_external(asset: &GcpAsset, context: &GcpContext) -> bool {
    gcp_asset_region(asset) == "global" && url_map_scheme(asset, context) != "INTERNAL_MANAGED"
}

fn regional_internal(asset: &GcpAsset, context: &GcpContext) -> bool {
    let scheme = url_map_scheme(asset, context);
    gcp_asset_region(asset) != "global" && (scheme.is_empty() || scheme == "INTERNAL_MANAGED")
}

fn cluster_derived(asset: &GcpAsset) -> Map<String, Value> {
    let pools: Vec<String> = read_array(asset.data.get("nodePools"))
        .iter()
        .map(|pool| {
            let name = read_text(pool.get("name"));
            let machine_type = read_text(
                pool.get("config")
                    .and_then(|config| config.get("machineType")),
            );
            if !name.is_empty() && !machine_type.is_empty() {
                format!("{name} ({machine_type})")
            } else {
                name
            }
        })
        .filter(|pool| !pool.is_empty())
        .collect();
    let mut derived = Map::new();
    derived.insert("nodePools".to_string(), json!(pools));
    derived
}

fn cluster_relationships(asset: &GcpAsset) -> Vec<Relationship> {
    let subnetwork = compute_url_to_full_name(&text_at(&asset.data, "networkConfig.subnetwork"));
    let network = compute_url_to_full_name(&text_at(&asset.data, "networkConfig.network"));
    let mut relationships = Vec::new();
    if !subnetwork.is_empty() {
        relationships.push(runs_in(subnetwork, GCP_SUBNETWORK_TYPE));
    }
    if !network.is_empty() {
        relationships.push(runs_in(network, GCP_NETWORK_TYPE));
    }
    relationships
}

fn cluster_endpoints(asset: &GcpAsset) -> Vec<Value> {
    vec![
        at(asset, "endpoint"),
        at(asset, "privateClusterConfig.privateEndpoint"),
    ]
}

/// `GCP_INVENTORY_TYPES`, in Node's order: the first type that takes an asset is its type.
static GCP_INVENTORY_TYPES: [GcpType; 22] = [
    GcpType {
        asset_type: GCP_INSTANCE_TYPE,
        monitored_type: Some("gce_instance"),
        labels: Some(instance_labels),
        // Its machine type first - kept as its URL - so OneUptime can size it.
        properties: &[
            "machineType",
            "status",
            "cpuPlatform",
            "scheduling.preemptible",
            "deletionProtection",
        ],
        relationships: Some(network_relationships),
        endpoints: Some(instance_addresses),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "sqladmin.googleapis.com/Instance",
        monitored_type: Some("cloudsql_database"),
        labels: Some(sql_labels),
        properties: &[
            "databaseVersion",
            "state",
            "settings.tier",
            "settings.availabilityType",
            "settings.dataDiskSizeGb",
            "settings.dataDiskType",
        ],
        endpoints: Some(sql_endpoints),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "storage.googleapis.com/Bucket",
        monitored_type: Some("gcs_bucket"),
        labels: Some(bucket_labels),
        properties: &["storageClass", "location", "locationType"],
        ..NO_TYPE
    },
    GcpType {
        asset_type: "run.googleapis.com/Service",
        monitored_type: Some("cloud_run_revision"),
        labels: Some(run_labels),
        properties: &["ingress", "launchStage"],
        endpoints: Some(run_endpoints),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "cloudfunctions.googleapis.com/CloudFunction",
        monitored_type: Some("cloud_function"),
        labels: Some(function_labels),
        properties: &["runtime", "status", "availableMemoryMb", "timeout"],
        endpoints: Some(function_v1_endpoints),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "cloudfunctions.googleapis.com/Function",
        monitored_type: Some("cloud_function"),
        labels: Some(function_labels),
        properties: &[
            "state",
            "environment",
            "buildConfig.runtime",
            "serviceConfig.availableMemory",
            "serviceConfig.timeoutSeconds",
        ],
        endpoints: Some(function_v2_endpoints),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "redis.googleapis.com/Instance",
        monitored_type: Some("redis_instance"),
        labels: Some(redis_labels),
        properties: &["tier", "memorySizeGb", "redisVersion", "state"],
        endpoints: Some(redis_endpoints),
        ..NO_TYPE
    },
    GcpType {
        asset_type: "spanner.googleapis.com/Instance",
        monitored_type: Some("spanner_instance"),
        labels: Some(spanner_labels),
        properties: &["config", "nodeCount", "processingUnits", "state"],
        ..NO_TYPE
    },
    GcpType {
        asset_type: "pubsub.googleapis.com/Topic",
        monitored_type: Some("pubsub_topic"),
        labels: Some(topic_labels),
        properties: &["messageRetentionDuration"],
        ..NO_TYPE
    },
    GcpType {
        asset_type: "pubsub.googleapis.com/Subscription",
        monitored_type: Some("pubsub_subscription"),
        labels: Some(subscription_labels),
        properties: &[
            "ackDeadlineSeconds",
            "messageRetentionDuration",
            "enableMessageOrdering",
        ],
        relationships: Some(subscription_relationships),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_NETWORK_TYPE,
        properties: &["autoCreateSubnetworks", "routingConfig.routingMode", "mtu"],
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_SUBNETWORK_TYPE,
        // A dual-stack subnet's IPv6 range too: Security Events reads a proxy-only subnet's.
        properties: &[
            "ipCidrRange",
            "ipv6CidrRange",
            "internalIpv6Prefix",
            "gatewayAddress",
            "purpose",
            "stackType",
            "privateIpGoogleAccess",
        ],
        relationships: Some(in_network),
        ..NO_TYPE
    },
    GcpType {
        // A firewall rule guards the instances of its network it targets.
        asset_type: GCP_FIREWALL_TYPE,
        properties: &[
            "direction",
            "priority",
            "disabled",
            "allowed",
            "denied",
            "sourceRanges",
            "destinationRanges",
            "sourceTags",
            "targetTags",
            "targetServiceAccounts",
        ],
        derived: Some(firewall_derived),
        relationships: Some(in_network),
        ..NO_TYPE
    },
    // A Cloud Armor security policy: what the project's blocklist can be enforced in.
    GcpType {
        asset_type: CLOUD_ARMOR_POLICY_ASSET_TYPE,
        properties: &["type", "description"],
        ..NO_TYPE
    },
    // A URL map is an Application Load Balancer, filed under the monitored resource its
    // metrics name; one whose metrics OneUptime does not read yet is still listed.
    GcpType {
        asset_type: GCP_URL_MAP_TYPE,
        monitored_type: Some("https_lb_rule"),
        matches: Some(global_external),
        labels: Some(url_map_labels),
        properties: URL_MAP_PROPERTIES,
        derived: Some(url_map_derived),
        relationships: Some(url_map_routes),
        endpoints: Some(url_map_host_values),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_URL_MAP_TYPE,
        monitored_type: Some("internal_http_lb_rule"),
        matches: Some(regional_internal),
        labels: Some(regional_url_map_labels),
        properties: URL_MAP_PROPERTIES,
        derived: Some(url_map_derived),
        relationships: Some(url_map_routes),
        endpoints: Some(url_map_host_values),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_URL_MAP_TYPE,
        properties: URL_MAP_PROPERTIES,
        derived: Some(url_map_derived),
        relationships: Some(url_map_routes),
        endpoints: Some(url_map_host_values),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_BACKEND_SERVICE_TYPE,
        properties: BACKEND_SERVICE_PROPERTIES,
        relationships: Some(backend_service_routes),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_REGION_BACKEND_SERVICE_TYPE,
        resource_type: Some(GCP_BACKEND_SERVICE_TYPE),
        properties: BACKEND_SERVICE_PROPERTIES,
        relationships: Some(backend_service_routes),
        ..NO_TYPE
    },
    // A forwarding rule is a load balancer's address; what it sends to is drawn once the
    // project is read (`addGcpLoadBalancerEdges`).
    GcpType {
        asset_type: GCP_FORWARDING_RULE_TYPE,
        properties: FORWARDING_RULE_PROPERTIES,
        relationships: Some(forwarding_rule_network),
        endpoints: Some(forwarding_rule_address),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_GLOBAL_FORWARDING_RULE_TYPE,
        resource_type: Some(GCP_FORWARDING_RULE_TYPE),
        properties: FORWARDING_RULE_PROPERTIES,
        relationships: Some(forwarding_rule_network),
        endpoints: Some(forwarding_rule_address),
        ..NO_TYPE
    },
    GcpType {
        asset_type: GCP_GKE_CLUSTER_TYPE,
        labels_field: Some("resourceLabels"),
        properties: &[
            "status",
            "currentMasterVersion",
            "currentNodeVersion",
            "currentNodeCount",
            "autopilot.enabled",
            "releaseChannel.channel",
            "nodePools",
            "privateClusterConfig.enablePrivateNodes",
        ],
        // Its node pools as people read them: "default-pool (e2-standard-4)".
        derived: Some(cluster_derived),
        relationships: Some(cluster_relationships),
        endpoints: Some(cluster_endpoints),
        ..NO_TYPE
    },
];

/// The type an asset is kept as: the first of its asset type's that takes it
/// (`getGcpInventoryType`).
fn type_of(asset: &GcpAsset, context: &GcpContext) -> Option<&'static GcpType> {
    GCP_INVENTORY_TYPES.iter().find(|candidate| {
        candidate.asset_type == asset.asset_type
            && candidate
                .matches
                .is_none_or(|matches| matches(asset, context))
    })
}

/// The type a type's resources are kept as (`getGcpInventoryResourceType`).
fn resource_type_of(candidate: &GcpType) -> &'static str {
    candidate
        .monitored_type
        .or(candidate.resource_type)
        .unwrap_or(candidate.asset_type)
}

/// Every type a full listing of a project lists, each once: what is gone from it is gone.
pub fn listed_resource_types() -> Vec<String> {
    let mut types: Vec<String> = Vec::new();
    for candidate in &GCP_INVENTORY_TYPES {
        let resource_type = resource_type_of(candidate).to_string();
        if !types.contains(&resource_type) {
            types.push(resource_type);
        }
    }
    types
}

/// Every type a project's listing asks Cloud Asset for, once each (`getGcpListedAssetTypes`).
pub fn listed_asset_types() -> Vec<&'static str> {
    let mut types: Vec<&'static str> = Vec::new();
    for asset_type in GCP_INVENTORY_TYPES
        .iter()
        .map(|candidate| candidate.asset_type)
        .chain(GCP_LOOKUP_ASSET_TYPES)
    {
        if !types.contains(&asset_type) {
            types.push(asset_type);
        }
    }
    types
}

/// The identity of an asset: its metrics' own, or a network's of the same shape
/// (`getGcpInventoryIdentity`).
fn identity_of(
    candidate: &GcpType,
    asset: &GcpAsset,
    context: &GcpContext,
) -> Option<MonitoredResource> {
    if let (Some(monitored_type), Some(labels)) = (candidate.monitored_type, candidate.labels) {
        let labels = labels(asset, context)?;
        let mut attributes: BTreeMap<String, String> = BTreeMap::new();
        attributes.insert(
            "resource.gcp.resource_type".to_string(),
            monitored_type.to_string(),
        );
        for (key, value) in labels {
            if !value.is_empty() {
                attributes.insert(format!("resource.{key}"), value);
            }
        }
        return MonitoredResource::of("gcp_inventory", &attributes);
    }
    let name = tail(&text_at(&asset.data, "name"));
    if name.is_empty() {
        return None;
    }
    // A regional asset's region is part of its identity: every region of an auto mode network
    // has a subnet called "default". A global one's is its project and name alone.
    let place = gcp_asset_region(asset);
    let resource_type = resource_type_of(candidate);
    let mut identity = vec!["gcp", resource_type, context.project_id.as_str()];
    if place != "global" {
        identity.push(place.as_str());
    }
    identity.push(name.as_str());
    Some(MonitoredResource::listed(
        "gcp",
        resource_type,
        &name,
        &asset.name,
        &context.project_id,
        // A zonal cluster is in its zone's region, as a VM is.
        &gcp_zone_region(&place),
        &identity.join("|"),
        Map::new(),
    ))
}

/// One asset as an inventory item (`buildGcpInventoryItem`), or none for one of no type kept.
pub fn build_item(asset: &GcpAsset, context: &GcpContext) -> Option<InventoryItem> {
    let candidate = type_of(asset, context)?;
    let resource = identity_of(candidate, asset, context)?;
    let mut source = asset.data.clone();
    if let (Some(derived), Value::Object(fields)) = (candidate.derived, &mut source) {
        fields.extend(derived(asset));
    }
    let display_name = tail(&text_at(&asset.data, "name"));
    Some(InventoryItem {
        resource,
        // "projects/p/locations/l/services/checkout" and "checkout" alike.
        display_name: (!display_name.is_empty()).then_some(display_name),
        tags: normalize_tags(asset.data.get(candidate.labels_field.unwrap_or("labels"))),
        properties: pick_properties(&source, candidate.properties),
        relationships: bound_relationships(
            &candidate
                .relationships
                .map(|relationships| relationships(asset))
                .unwrap_or_default(),
        ),
        endpoints: normalize_endpoints(
            candidate
                .endpoints
                .map(|endpoints| endpoints(asset))
                .unwrap_or_default()
                .iter()
                .map(Some),
        ),
    })
}

fn add_relationships(item: &mut InventoryItem, more: Vec<Relationship>) {
    let mut all = std::mem::take(&mut item.relationships);
    all.extend(more);
    item.relationships = bound_relationships(&all);
}

/// A topic sends to its subscriptions (`addGcpTopicEdges`).
fn add_topic_edges(items: &mut [InventoryItem], assets: &[&GcpAsset]) {
    let topics: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.resource.resource_type == "pubsub_topic")
        .map(|(index, _)| (text_at(&assets[index].data, "name").to_lowercase(), index))
        .collect();
    for index in 0..items.len() {
        if items[index].resource.resource_type != "pubsub_subscription" {
            continue;
        }
        let Some(&topic) = topics.get(&text_at(&assets[index].data, "topic").to_lowercase()) else {
            continue;
        };
        let subscription = items[index].resource.provider_resource_id.clone();
        add_relationships(
            &mut items[topic],
            vec![Relationship::new(
                RelationshipKind::RoutesTo,
                subscription,
                Some("pubsub_subscription"),
            )],
        );
    }
}

/// A firewall rule guards the instances of its network it targets: those with one of its target
/// tags, those running as one of its target service accounts, or - with neither - every
/// instance of the network. A disabled rule guards none (`addGcpFirewallEdges`).
fn add_firewall_edges(items: &mut [InventoryItem], assets: &[&GcpAsset]) {
    struct Firewall {
        target: String,
        network: String,
        tags: Vec<String>,
        service_accounts: Vec<String>,
    }
    let texts = |values: &[Value], lower: bool| -> Vec<String> {
        values
            .iter()
            .map(|value| read_text(Some(value)))
            .map(|value| if lower { value.to_lowercase() } else { value })
            .filter(|value| !value.is_empty())
            .collect()
    };
    let firewalls: Vec<Firewall> = items
        .iter()
        .enumerate()
        .filter(|(index, _)| {
            assets[*index].asset_type == GCP_FIREWALL_TYPE
                && assets[*index].data.get("disabled") != Some(&Value::Bool(true))
        })
        .filter_map(|(index, item)| {
            let data = &assets[index].data;
            let network = compute_url_to_full_name(&text_at(data, "network")).to_lowercase();
            (!network.is_empty()).then(|| Firewall {
                target: item.resource.provider_resource_id.clone(),
                network,
                tags: texts(read_array(data.get("targetTags")), false),
                service_accounts: texts(read_array(data.get("targetServiceAccounts")), true),
            })
        })
        .collect();
    if firewalls.is_empty() {
        return;
    }
    for (index, item) in items.iter_mut().enumerate() {
        let data = &assets[index].data;
        if assets[index].asset_type != GCP_INSTANCE_TYPE {
            continue;
        }
        let networks: HashSet<String> = read_array(data.get("networkInterfaces"))
            .iter()
            .map(|network_interface| {
                compute_url_to_full_name(&read_text(network_interface.get("network")))
                    .to_lowercase()
            })
            .filter(|network| !network.is_empty())
            .collect();
        let tags: HashSet<String> = texts(
            read_array(data.get("tags").and_then(|tags| tags.get("items"))),
            false,
        )
        .into_iter()
        .collect();
        let service_accounts: HashSet<String> = read_array(data.get("serviceAccounts"))
            .iter()
            .map(|account| read_text(account.get("email")).to_lowercase())
            .filter(|account| !account.is_empty())
            .collect();
        let guards: Vec<Relationship> = firewalls
            .iter()
            .filter(|firewall| networks.contains(&firewall.network))
            .filter(|firewall| {
                (firewall.tags.is_empty() && firewall.service_accounts.is_empty())
                    || firewall.tags.iter().any(|tag| tags.contains(tag))
                    || firewall
                        .service_accounts
                        .iter()
                        .any(|account| service_accounts.contains(account))
            })
            .map(|firewall| {
                Relationship::new(
                    RelationshipKind::ProtectedBy,
                    firewall.target.as_str(),
                    Some(GCP_FIREWALL_TYPE),
                )
            })
            .collect();
        if !guards.is_empty() {
            add_relationships(item, guards);
        }
    }
}

/// A GKE node is a VM GKE labels with its cluster's name and location: it is part of that
/// cluster - never a guess between two (`addGcpClusterNodeEdges`).
fn add_cluster_node_edges(items: &mut [InventoryItem], assets: &[&GcpAsset]) {
    let clusters: Vec<(String, String, String)> = items
        .iter()
        .enumerate()
        .filter(|(index, _)| assets[*index].asset_type == GCP_GKE_CLUSTER_TYPE)
        .map(|(index, item)| {
            let asset = assets[index];
            let location = Some(text_at(&asset.data, "location"))
                .filter(|location| !location.is_empty())
                .unwrap_or_else(|| asset.location.clone())
                .to_lowercase();
            (
                text_at(&asset.data, "name"),
                location,
                item.resource.provider_resource_id.clone(),
            )
        })
        .collect();
    if clusters.is_empty() {
        return;
    }
    for (index, item) in items.iter_mut().enumerate() {
        if assets[index].asset_type != GCP_INSTANCE_TYPE {
            continue;
        }
        let name = item
            .tags
            .get("goog-k8s-cluster-name")
            .map(|name| trim_js(name).to_string())
            .unwrap_or_default();
        let location = item
            .tags
            .get("goog-k8s-cluster-location")
            .map(|location| trim_js(location).to_lowercase())
            .unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let matching: Vec<&(String, String, String)> = clusters
            .iter()
            .filter(|(cluster, at, _)| *cluster == name && (location.is_empty() || *at == location))
            .collect();
        if let [(_, _, target)] = matching.as_slice() {
            let target = target.clone();
            add_relationships(
                item,
                vec![Relationship::new(
                    RelationshipKind::PartOf,
                    target,
                    Some(GCP_GKE_CLUSTER_TYPE),
                )],
            );
        }
    }
}

/// What a load balancer's forwarding rules send to (`addGcpLoadBalancerEdges`): a rule names a
/// target proxy, which names the URL map or the backend service; or a backend service or a
/// target pool itself. A rule that sends to a URL map the project holds gives the URL map its
/// address too, so a website monitor of that address is linked to the load balancer.
fn add_load_balancer_edges(items: &mut [InventoryItem], assets: &[&GcpAsset], listed: &[GcpAsset]) {
    let proxies: HashMap<String, String> = listed
        .iter()
        .filter(|asset| GCP_LOOKUP_ASSET_TYPES.contains(&asset.asset_type.as_str()))
        .filter_map(|asset| {
            let url_map = text_at(&asset.data, "urlMap");
            let named = if url_map.is_empty() {
                text_at(&asset.data, "service")
            } else {
                url_map
            };
            let target = compute_url_to_full_name(&named);
            (!target.is_empty()).then(|| (asset.name.to_lowercase(), target))
        })
        .collect();
    let by_id: HashMap<String, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.resource.provider_resource_id.to_lowercase(), index))
        .collect();
    for index in 0..items.len() {
        let asset = assets[index];
        if asset.asset_type != GCP_FORWARDING_RULE_TYPE
            && asset.asset_type != GCP_GLOBAL_FORWARDING_RULE_TYPE
        {
            continue;
        }
        let target = text_at(&asset.data, "target");
        let said = if target.is_empty() {
            text_at(&asset.data, "backendService")
        } else {
            target
        };
        let named = compute_url_to_full_name(&said);
        if named.is_empty() {
            continue;
        }
        let target = proxies.get(&named.to_lowercase()).cloned().unwrap_or(named);
        let held = by_id.get(&target.to_lowercase()).copied();
        let relationship = match held {
            Some(held) => Relationship::new(
                RelationshipKind::RoutesTo,
                items[held].resource.provider_resource_id.clone(),
                Some(items[held].resource.resource_type.clone().as_str()),
            ),
            None => {
                let target_type = compute_type_of(&target);
                Relationship::new(RelationshipKind::RoutesTo, target, target_type)
            }
        };
        add_relationships(&mut items[index], vec![relationship]);
        if let Some(held) = held {
            if assets[held].asset_type == GCP_URL_MAP_TYPE {
                let addresses = std::mem::take(&mut items[index].endpoints);
                let mut endpoints: Vec<Value> = items[held]
                    .endpoints
                    .iter()
                    .map(|host| Value::from(host.as_str()))
                    .collect();
                endpoints.extend(addresses.into_iter().map(Value::from));
                items[held].endpoints = normalize_endpoints(endpoints.iter().map(Some));
            }
        }
    }
}

/// Every edge that takes more than one asset to draw, once all of a project's assets are read
/// (`addGcpInventoryEdges`).
pub fn add_inventory_edges(items: &mut [InventoryItem], assets: &[&GcpAsset], listed: &[GcpAsset]) {
    add_topic_edges(items, assets);
    add_firewall_edges(items, assets);
    add_load_balancer_edges(items, assets, listed);
    add_cluster_node_edges(items, assets);
}

/// One project's assets as items, with the edges drawn across them.
pub fn build_project_items(project_id: &str, listed: &[GcpAsset]) -> Vec<InventoryItem> {
    let context = build_context(project_id, listed);
    let mut items = Vec::new();
    let mut assets: Vec<&GcpAsset> = Vec::new();
    for asset in listed {
        if let Some(item) = build_item(asset, &context) {
            items.push(item);
            assets.push(asset);
        }
    }
    add_inventory_edges(&mut items, &assets, listed);
    items
}

// ---------------------------------------------------------------------------------------------
// The calls
// ---------------------------------------------------------------------------------------------

/// Every asset of the inventory's types in one project, page by page (`listAssets`):
/// `complete` is false when it stopped at its last page.
async fn list_assets(
    clouds: &Clouds,
    token: &str,
    project_id: &str,
    budget: &ReadBudget,
) -> Result<(Vec<GcpAsset>, bool), ReadError> {
    let mut assets = Vec::new();
    let mut page_token = String::new();
    for _ in 0..MAX_PAGES {
        let mut query: Vec<String> = vec!["contentType=RESOURCE".to_string()];
        query.extend(
            listed_asset_types()
                .iter()
                .map(|asset_type| format!("assetTypes={}", encode(asset_type))),
        );
        query.push(format!("pageSize={PAGE_SIZE}"));
        query.push(format!("pageToken={}", encode(&page_token)));
        let url = format!(
            "{}/projects/{}/assets?{}",
            clouds.endpoints.gcp_asset(),
            encode(project_id),
            query.join("&")
        );
        let answer = request(
            clouds,
            token,
            &url,
            None,
            "assets request",
            ASSET_API,
            budget,
        )
        .await?;
        for asset in read_array(answer.get("assets")) {
            let resource = asset
                .get("resource")
                .filter(|resource| resource.is_object());
            assets.push(GcpAsset {
                name: read_text(asset.get("name")),
                asset_type: read_text(asset.get("assetType")),
                location: read_text(resource.and_then(|resource| resource.get("location"))),
                data: resource
                    .and_then(|resource| resource.get("data"))
                    .filter(|data| data.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({})),
            });
        }
        let next = read_text(answer.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            return Ok((assets, true));
        }
        page_token = next;
    }
    Ok((assets, false))
}

/// Every asset of one type in one project, page by page, each as its resource's own data
/// (`GcpInventoryClient.listAssetsOfType`): a project's Compute Engine commitments
/// (`compute.googleapis.com/Commitment`), read with the Cloud Asset Viewer role the connection
/// already holds. `complete` is false when it stopped at its page limit.
pub(crate) async fn list_assets_of_type(
    clouds: &Clouds,
    token: &str,
    project_id: &str,
    asset_type: &str,
    budget: &ReadBudget,
) -> Result<(Vec<Map<String, Value>>, bool), ReadError> {
    let mut resources = Vec::new();
    let mut page_token = String::new();
    for _ in 0..MAX_PAGES {
        let mut query = vec![
            "contentType=RESOURCE".to_string(),
            format!("assetTypes={}", encode(asset_type)),
            format!("pageSize={PAGE_SIZE}"),
        ];
        if !page_token.is_empty() {
            query.push(format!("pageToken={}", encode(&page_token)));
        }
        let url = format!(
            "{}/projects/{}/assets?{}",
            clouds.endpoints.gcp_asset(),
            encode(project_id),
            query.join("&")
        );
        let answer = request(
            clouds,
            token,
            &url,
            None,
            "assets request",
            ASSET_API,
            budget,
        )
        .await?;
        for asset in read_array(answer.get("assets")) {
            let Some(data) = asset
                .get("resource")
                .and_then(|resource| resource.get("data"))
                .and_then(Value::as_object)
            else {
                continue;
            };
            if !data.is_empty() {
                resources.push(data.clone());
            }
        }
        let next = read_text(answer.get("nextPageToken"));
        if next.is_empty() || next == page_token {
            return Ok((resources, true));
        }
        page_token = next;
    }
    Ok((resources, false))
}

/// What the project is called, or "" when Resource Manager does not say (`getProjectName`).
async fn project_name(
    clouds: &Clouds,
    token: &str,
    project_id: &str,
    budget: &ReadBudget,
) -> Result<String, ReadError> {
    let url = format!(
        "{}/projects/{}",
        clouds.endpoints.gcp_resource_manager(),
        encode(project_id)
    );
    match request(
        clouds,
        token,
        &url,
        None,
        "project request",
        RESOURCE_MANAGER_API,
        budget,
    )
    .await
    {
        Ok(answer) => Ok(read_text(answer.get("displayName"))),
        Err(ReadError::BudgetSpent) => Err(ReadError::BudgetSpent),
        Err(_) => Ok(String::new()),
    }
}

fn iso(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// When each project's inventory was last read (`accountStates[project].inventoryReadAt`).
fn inventory_read_at(state: &Map<String, Value>, project_id: &str) -> Option<DateTime<Utc>> {
    project_read_at(state, project_id, "inventoryReadAt")
}

/// When a project was last read for `field` (`inventoryReadAt`, `changesReadAt`).
pub(super) fn project_read_at(
    state: &Map<String, Value>,
    project_id: &str,
    field: &str,
) -> Option<DateTime<Utc>> {
    state
        .get("accountStates")
        .and_then(|states| states.get(project_id))
        .and_then(|project| project.get(field))
        .and_then(Value::as_str)
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok())
        .map(|at| at.with_timezone(&Utc))
}

/// A project's inventory was read (or tried): the others go first next time (`markProjectRead`).
fn mark_project_read(state: &mut Map<String, Value>, project_id: &str, now: DateTime<Utc>) {
    mark_project_read_for(state, project_id, "inventoryReadAt", now);
}

/// A project read (or tried) for `field`: the others go first next time (`markProjectRead`).
pub(super) fn mark_project_read_for(
    state: &mut Map<String, Value>,
    project_id: &str,
    field: &str,
    now: DateTime<Utc>,
) {
    let states = state.entry("accountStates").or_insert_with(|| json!({}));
    if !states.is_object() {
        *states = json!({});
    }
    if let Some(states) = states.as_object_mut() {
        let project = states
            .entry(project_id.to_string())
            .or_insert_with(|| json!({}));
        if !project.is_object() {
            *project = json!({});
        }
        if let Some(project) = project.as_object_mut() {
            project.insert(field.to_string(), Value::from(iso(now)));
        }
    }
}

/// The projects' inventory (`GcpCloudConnector.readInventory`): every asset of the inventory's
/// types in each project read, and each project's name - the project listed least recently first,
/// so a listing that stops at its limit lists the others next time. A project whose Cloud Asset
/// API is off, or that the service account may not list, is a warning that says what to run.
pub async fn read_inventory(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    now: DateTime<Utc>,
    budget: &ReadBudget,
) -> Result<InventoryResult, CloudError> {
    let key = read_key(settings)?;
    let organization: Vec<(String, String)> = if is_organization(settings) {
        crate::cloud_costs::gcp::organization_projects(state)
    } else {
        Vec::new()
    };
    let names: HashMap<String, String> = organization.iter().cloned().collect();
    let candidates: Vec<String> = if organization.is_empty() {
        named_projects(settings)
            .into_iter()
            .take(GCP_MAX_PROJECTS)
            .collect()
    } else {
        organization.iter().map(|(id, _)| id.clone()).collect()
    };
    let projects =
        order_least_recently_read(candidates, |project| inventory_read_at(state, project));

    let mut result = InventoryResult {
        complete: true,
        ..InventoryResult::default()
    };
    let token = match sign_in(clouds, settings, &key).await {
        Ok(token) => token,
        Err(ReadError::Cloud(error)) => return Err(error),
        Err(ReadError::BudgetSpent) => {
            result.complete = false;
            return Ok(result);
        }
    };
    let resource_types = listed_resource_types();
    for project_id in projects {
        if budget.is_spent() {
            result.complete = false;
            break;
        }
        let (assets, complete) = match list_assets(clouds, &token, &project_id, budget).await {
            Ok(listing) => listing,
            Err(ReadError::BudgetSpent) => {
                result.complete = false;
                break;
            }
            Err(ReadError::Cloud(error)) if error.kind == FailureKind::Authentication => {
                return Err(error)
            }
            Err(ReadError::Cloud(error)) => {
                mark_project_read(state, &project_id, now);
                result.warnings.push(if error.kind == FailureKind::Permission {
                    format!(
                        "The service account may not list the resources of {project_id}. Run the setup command again: it gives it the Cloud Asset Viewer role."
                    )
                } else {
                    format!("Could not list the resources of {project_id}: {}", error.message)
                });
                result.accounts.push(InventoryAccount {
                    account_id: project_id,
                    ..InventoryAccount::default()
                });
                continue;
            }
        };
        mark_project_read(state, &project_id, now);
        result
            .items
            .extend(build_project_items(&project_id, &assets));
        if complete {
            result.completely_listed.push(CompleteListing {
                account_id: project_id.clone(),
                resource_types: resource_types.clone(),
                regions: None,
            });
        } else {
            result.complete = false;
        }
        let name = match names.get(&project_id).filter(|name| !name.is_empty()) {
            Some(name) => name.clone(),
            None => project_name(clouds, &token, &project_id, budget)
                .await
                .unwrap_or_default(),
        };
        result.accounts.push(InventoryAccount {
            account_id: project_id,
            name: (!name.is_empty()).then_some(name),
            complete,
            types_not_listed: Vec::new(),
        });
    }
    if is_organization(settings) {
        let total = state
            .get("organizationAccountCount")
            .and_then(Value::as_u64)
            .and_then(|count| usize::try_from(count).ok())
            .unwrap_or(organization.len());
        if let Some(warning) = organization_limit_warning(total, "projects") {
            result.warnings.insert(0, warning);
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's `GcpInventory.ts` made of a project's Cloud Asset listing (at `9d77202ce4e`, by
    /// a script run against it): every item with its identity, labels, properties,
    /// relationships, endpoints and fingerprint, once the project's edges were drawn.
    const NODE: &str = include_str!("fixtures/node_gcp_inventory.json");

    fn assets_of(node: &Value) -> Vec<GcpAsset> {
        node["assets"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|asset| GcpAsset {
                name: asset["name"].as_str().unwrap_or_default().to_string(),
                asset_type: asset["assetType"].as_str().unwrap_or_default().to_string(),
                location: asset["location"].as_str().unwrap_or_default().to_string(),
                data: asset["data"].clone(),
            })
            .collect()
    }

    #[test]
    fn every_asset_becomes_the_item_node_made_of_it() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        let project = node["projectId"].as_str().unwrap_or_default();
        let items = build_project_items(project, &assets_of(&node));
        let expected = node["items"].as_array().ok_or("no items")?;
        assert_eq!(items.len(), expected.len());
        for (item, expected) in items.iter().zip(expected) {
            let made = json!({
                "resource": {
                    "provider": item.resource.provider,
                    "resourceType": item.resource.resource_type,
                    "name": item.resource.name,
                    "providerResourceId": item.resource.provider_resource_id,
                    "accountId": item.resource.account_id,
                    "region": item.resource.region,
                    "resourceGroup": item.resource.resource_group,
                    "identifier": item.resource.identifier(),
                },
                "displayName": item.display_name,
                "tags": item.tags,
                "properties": item.properties,
                "relationships": item.relationships.iter().map(Relationship::to_json).collect::<Vec<_>>(),
                "endpoints": item.endpoints,
                "fingerprint": item.fingerprint(),
            });
            assert_eq!(&made, expected, "{}", item.resource.provider_resource_id);
        }
        Ok(())
    }

    #[test]
    fn the_listing_asks_and_keeps_the_types_node_did() -> TestResult {
        let node: Value = serde_json::from_str(NODE)?;
        assert_eq!(json!(listed_asset_types()), node["listedAssetTypes"]);
        assert_eq!(json!(listed_resource_types()), node["resourceTypes"]);
        for case in node["fullNames"].as_array().ok_or("no names")? {
            assert_eq!(
                compute_url_to_full_name(case[0].as_str().unwrap_or_default()),
                case[1].as_str().unwrap_or_default()
            );
        }
        for case in node["zoneRegions"].as_array().ok_or("no zones")? {
            assert_eq!(
                gcp_zone_region(case[0].as_str().unwrap_or_default()),
                case[1].as_str().unwrap_or_default()
            );
        }
        Ok(())
    }
}
