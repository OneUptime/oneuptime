//! An Azure connection's inventory (Node's `Azure/AzureInventory.ts`, `AzureKql.ts` and
//! `AzureCloudConnector.readInventory`): every resource of the types OneUptime knows, from one
//! Azure Resource Graph query over the subscriptions read, with its tags, a few properties,
//! what it is part of, attached to, runs in, is protected by and sends traffic to, and the host
//! names it answers on.
//!
//! Azure lists a subnet inside its virtual network, never as a resource of its own, so whatever
//! runs in a subnet runs in that subnet's virtual network too, which the account does hold. What
//! one row cannot say alone is read across the rows ([`build_inventory_items`]): a virtual
//! machine runs where its network interfaces do, and a load balancer or an application gateway
//! sends traffic to the interfaces, scale sets and apps in its backend pools.
//!
//! The query projects only the fields kept, so a subscription of thousands of resources is a
//! few pages, and nothing a resource's properties hold beyond them - a connection string, an
//! app setting - ever leaves Azure. Monitoring Reader may run it.
//!
//! Each row is identified the way its Azure Monitor metrics are - by its ARM id, through the
//! metrics ingest's own resolver - so a listed resource and the one its metrics name are one row.

use super::azure_subscriptions::{
    is_in_use, keep_not_read, not_read_warning, part_by_access, read_in_full,
};
use super::inventory::{
    bound_relationships, normalize_endpoints, normalize_host, normalize_tags, pick_properties,
    read_path, CompleteListing, InventoryAccount, InventoryItem, InventoryResult, Relationship,
    RelationshipKind,
};
use crate::cloud_costs::records::ReadBudget;
use crate::cloud_savings::azure::{explain_expired_secret, is_guid, sign_in};
use crate::cloud_savings::cloud::{scrub, split_list, CloudError, ConnectionSettings, FailureKind};
use crate::cloud_savings::clouds::Clouds;
use ou_telemetry::discovery::cloud_monitored::{AzureResourceId, MonitoredResource};
use ou_telemetry::pipelines::trim_js;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// `AZURE_RESOURCE_GRAPH_API_VERSION`.
const RESOURCE_GRAPH_API_VERSION: &str = "2022-10-01";
/// Rows of one Resource Graph page (`RESOURCE_GRAPH_PAGE_SIZE`).
const RESOURCE_GRAPH_PAGE_SIZE: u32 = 1000;
/// Pages of one query at most (`RESOURCE_GRAPH_MAX_PAGES`).
const RESOURCE_GRAPH_MAX_PAGES: usize = 20;
const SUBSCRIPTIONS_API_VERSION: &str = "2022-12-01";
/// Pages of the subscriptions' listing at most.
const SUBSCRIPTIONS_MAX_PAGES: usize = 50;
/// The most pages of a listing one read reads: a subscription's Activity Log, its Advisor
/// recommendations (`MAX_LIST_PAGES`).
const LIST_MAX_PAGES: usize = 50;
/// The most subscriptions read (`AZURE_MAX_SUBSCRIPTIONS`).
const MAX_SUBSCRIPTIONS: usize = 50;
const PROVIDER_TITLE: &str = "Azure";

/// The most rows Resource Graph's `mv-expand` makes of one row
/// (`AZURE_RESOURCE_GRAPH_MAX_EXPANDED_ROWS`): a network of more subnets loses the rest.
pub const RESOURCE_GRAPH_MAX_EXPANDED_ROWS: i64 = 2000;
/// Each subnet row's count of its network's subnets (`AZURE_NETWORK_SUBNET_COUNT_FIELD`).
pub const NETWORK_SUBNET_COUNT_FIELD: &str = "networkSubnetCount";
/// Networks one warning names before "and N more".
const MAX_NAMED_NETWORKS: usize = 5;

/// The types OneUptime knows and reads metrics of (`AZURE_RESOURCE_TYPES`).
pub const AZURE_RESOURCE_TYPES: [&str; 57] = [
    "Microsoft.Compute/virtualMachines",
    "Microsoft.Compute/virtualMachineScaleSets",
    "Microsoft.Compute/disks",
    "Microsoft.Network/loadBalancers",
    "Microsoft.Network/applicationGateways",
    "Microsoft.Network/publicIPAddresses",
    "Microsoft.Network/natGateways",
    "Microsoft.Network/virtualNetworkGateways",
    "Microsoft.Network/expressRouteCircuits",
    "Microsoft.Network/azureFirewalls",
    "Microsoft.Network/frontdoors",
    "Microsoft.Cdn/profiles",
    "Microsoft.Network/trafficmanagerprofiles",
    "Microsoft.Network/networkInterfaces",
    "Microsoft.Network/virtualNetworks",
    "Microsoft.Network/privateEndpoints",
    "Microsoft.Network/dnszones",
    "Microsoft.Network/bastionHosts",
    "Microsoft.Storage/storageAccounts",
    "Microsoft.RecoveryServices/vaults",
    "Microsoft.Web/sites",
    "Microsoft.Web/sites/slots",
    "Microsoft.Web/serverfarms",
    "Microsoft.Web/staticSites",
    "Microsoft.App/containerApps",
    "Microsoft.App/managedEnvironments",
    "Microsoft.ContainerInstance/containerGroups",
    "Microsoft.ContainerService/managedClusters",
    "Microsoft.ContainerRegistry/registries",
    "Microsoft.SignalRService/SignalR",
    "Microsoft.Sql/servers/databases",
    "Microsoft.Sql/servers/elasticpools",
    "Microsoft.Sql/managedInstances",
    "Microsoft.DBforPostgreSQL/flexibleServers",
    "Microsoft.DBforMySQL/flexibleServers",
    "Microsoft.DocumentDB/databaseAccounts",
    "Microsoft.Cache/redis",
    "Microsoft.Cache/redisEnterprise",
    "Microsoft.ServiceBus/namespaces",
    "Microsoft.EventHub/namespaces",
    "Microsoft.EventGrid/topics",
    "Microsoft.EventGrid/systemTopics",
    "Microsoft.EventGrid/namespaces",
    "Microsoft.ApiManagement/service",
    "Microsoft.Logic/workflows",
    "Microsoft.DataFactory/factories",
    "Microsoft.Synapse/workspaces",
    "Microsoft.Kusto/clusters",
    "Microsoft.StreamAnalytics/streamingjobs",
    "Microsoft.CognitiveServices/accounts",
    "Microsoft.Search/searchServices",
    "Microsoft.MachineLearningServices/workspaces",
    "Microsoft.KeyVault/vaults",
    "Microsoft.Insights/components",
    "Microsoft.OperationalInsights/workspaces",
    "Microsoft.Automation/automationAccounts",
    "Microsoft.Devices/IotHubs",
];

/// The properties a resource keeps, as the query names them (`AZURE_INVENTORY_PROPERTIES`).
pub const AZURE_INVENTORY_PROPERTIES: [&str; 17] = [
    "kind",
    "skuName",
    "skuTier",
    "provisioningState",
    "state",
    "vmSize",
    // A VM's own ID: what the host OneUptime's collector runs on in it stamps as its host.id.
    "vmId",
    "powerState",
    "osType",
    "version",
    // A subnet's ranges and what it is delegated to.
    "addressPrefix",
    "addressPrefixes",
    "delegatedTo",
    // A network security group's rules, one line each.
    "inbound",
    "outbound",
    // A managed disk's size in GiB.
    "diskSizeGB",
    // An application gateway's TCP and TLS listeners: 0 for one that forwards HTTP alone.
    "layer4ListenerCount",
];

/// The fields a resource's host names are read from (`ENDPOINT_FIELDS`).
const ENDPOINT_FIELDS: [&str; 12] = [
    "defaultHostName",
    "fullyQualifiedDomainName",
    "fqdn",
    "dnsFqdn",
    "ipAddress",
    "hostName",
    "documentEndpoint",
    "gatewayUrl",
    "ingressFqdn",
    "primaryWeb",
    "primaryBlob",
    "cname",
];

/// A subnet, as Azure Monitor and the catalog spell it (`AZURE_SUBNET_TYPE`).
pub const AZURE_SUBNET_TYPE: &str = "Microsoft.Network/virtualNetworks/subnets";
/// `AZURE_VIRTUAL_NETWORK_TYPE`.
pub const AZURE_VIRTUAL_NETWORK_TYPE: &str = "Microsoft.Network/virtualNetworks";
const AZURE_VIRTUAL_MACHINE_TYPE: &str = "Microsoft.Compute/virtualMachines";
const AZURE_NETWORK_INTERFACE_TYPE: &str = "Microsoft.Network/networkInterfaces";
const AZURE_SCALE_SET_TYPE: &str = "Microsoft.Compute/virtualMachineScaleSets";
const AZURE_APPLICATION_GATEWAY_TYPE: &str = "Microsoft.Network/applicationGateways";
/// `AZURE_NETWORK_SECURITY_GROUP_TYPE`.
pub const AZURE_NETWORK_SECURITY_GROUP_TYPE: &str = "Microsoft.Network/networkSecurityGroups";
const AZURE_MANAGED_CLUSTER_TYPE: &str = "Microsoft.ContainerService/managedClusters";
const AZURE_LOAD_BALANCER_TYPE: &str = "Microsoft.Network/loadBalancers";
const AZURE_PRIVATE_ENDPOINT_TYPE: &str = "Microsoft.Network/privateEndpoints";

/// The types the main query lists that publish no metrics of their own
/// (`AZURE_INVENTORY_ONLY_QUERY_TYPES`): network security groups and the WAF policies the
/// blocklist can be enforced in. Subnets come from a query of their own.
pub const AZURE_INVENTORY_ONLY_QUERY_TYPES: [&str; 3] = [
    AZURE_NETWORK_SECURITY_GROUP_TYPE,
    "Microsoft.Network/ApplicationGatewayWebApplicationFirewallPolicies",
    "Microsoft.Network/FrontDoorWebApplicationFirewallPolicies",
];

/// The most resources a connection keeps as having no metrics
/// (`AZURE_MAX_RESOURCES_WITHOUT_METRICS`).
pub const AZURE_MAX_RESOURCES_WITHOUT_METRICS: usize = 2000;

// ---------------------------------------------------------------------------------------------
// KQL, as OneUptime writes it (`AzureKql`)
// ---------------------------------------------------------------------------------------------

/// A text as a single-quoted KQL string literal that reads back as exactly the text
/// (`kqlStringLiteral`): the quote and the backslash escaped with a backslash; a line break, a
/// carriage return and a tab as `\n`, `\r` and `\t`; every other control character and the line
/// and paragraph separators as `\uXXXX`. Everything else stays as it is.
pub fn kql_string_literal(text: &str) -> String {
    let mut literal = String::from("'");
    for character in text.chars() {
        match character {
            '\\' => literal.push_str("\\\\"),
            '\'' => literal.push_str("\\'"),
            '\n' => literal.push_str("\\n"),
            '\r' => literal.push_str("\\r"),
            '\t' => literal.push_str("\\t"),
            other => {
                let code = u32::from(other);
                if code < 0x20 || (0x7f..=0x9f).contains(&code) || code == 0x2028 || code == 0x2029
                {
                    literal.push_str(&format!("\\u{code:04x}"));
                } else {
                    literal.push(other);
                }
            }
        }
    }
    literal.push('\'');
    literal
}

/// The literals of a list of texts, a comma between each (`kqlStringList`).
fn kql_string_list(values: &[String]) -> String {
    values
        .iter()
        .map(|value| kql_string_literal(value))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The inventory's query (`buildAzureInventoryQuery`): each type placed as a literal of its own,
/// as Resource Graph writes types, lowercased.
pub fn build_inventory_query() -> String {
    let types: Vec<String> = AZURE_RESOURCE_TYPES
        .iter()
        .chain(AZURE_INVENTORY_ONLY_QUERY_TYPES.iter())
        .map(|resource_type| resource_type.to_lowercase())
        .collect();
    [
        "Resources".to_string(),
        format!("| where type in~ ({})", kql_string_list(&types)),
        "| project id, name, type, location, resourceGroup, subscriptionId, tags, kind, managedBy,".to_string(),
        "  skuName = tostring(sku.name), skuTier = tostring(sku.tier),".to_string(),
        "  provisioningState = tostring(properties.provisioningState),".to_string(),
        "  state = tostring(properties.state),".to_string(),
        "  vmSize = tostring(properties.hardwareProfile.vmSize),".to_string(),
        "  vmId = tostring(properties.vmId),".to_string(),
        "  powerState = tostring(properties.extended.instanceView.powerState.displayStatus),".to_string(),
        "  osType = tostring(properties.storageProfile.osDisk.osType),".to_string(),
        "  version = tostring(properties.version),".to_string(),
        "  serverFarmId = tostring(properties.serverFarmId),".to_string(),
        "  virtualMachineId = tostring(properties.virtualMachine.id),".to_string(),
        "  privateEndpointId = tostring(properties.privateEndpoint.id),".to_string(),
        "  ipConfigurationId = tostring(properties.ipConfiguration.id),".to_string(),
        "  ipConfigurations = properties.ipConfigurations,".to_string(),
        "  defaultHostName = tostring(properties.defaultHostName),".to_string(),
        "  hostNames = properties.hostNames,".to_string(),
        "  fullyQualifiedDomainName = tostring(properties.fullyQualifiedDomainName),".to_string(),
        "  fqdn = tostring(properties.fqdn),".to_string(),
        "  dnsFqdn = tostring(properties.dnsSettings.fqdn),".to_string(),
        "  ipAddress = tostring(properties.ipAddress),".to_string(),
        "  hostName = tostring(properties.hostName),".to_string(),
        "  documentEndpoint = tostring(properties.documentEndpoint),".to_string(),
        "  gatewayUrl = tostring(properties.gatewayUrl),".to_string(),
        "  ingressFqdn = tostring(properties.configuration.ingress.fqdn),".to_string(),
        "  primaryWeb = tostring(properties.primaryEndpoints.web),".to_string(),
        "  primaryBlob = tostring(properties.primaryEndpoints.blob),".to_string(),
        "  cname = tostring(properties.cname),".to_string(),
        "  virtualNetworkSubnetId = tostring(properties.virtualNetworkSubnetId),".to_string(),
        "  subnetId = tostring(properties.subnet.id),".to_string(),
        "  gatewayIPConfigurations = properties.gatewayIPConfigurations,".to_string(),
        "  frontendIPConfigurations = properties.frontendIPConfigurations,".to_string(),
        "  agentPoolProfiles = properties.agentPoolProfiles,".to_string(),
        "  networkInterfaceConfigurations = properties.virtualMachineProfile.networkProfile.networkInterfaceConfigurations,".to_string(),
        "  infrastructureSubnetId = tostring(properties.vnetConfiguration.infrastructureSubnetId),".to_string(),
        "  networkSecurityGroupId = tostring(properties.networkSecurityGroup.id),".to_string(),
        "  managedEnvironmentId = coalesce(tostring(properties.managedEnvironmentId), tostring(properties.environmentId)),".to_string(),
        "  elasticPoolId = tostring(properties.elasticPoolId),".to_string(),
        "  natGatewayId = tostring(properties.natGateway.id),".to_string(),
        "  natGatewaySubnets = iff(type =~ 'microsoft.network/natgateways', properties.subnets, dynamic(null)),".to_string(),
        "  privateLinkServiceConnections = properties.privateLinkServiceConnections,".to_string(),
        "  manualPrivateLinkServiceConnections = properties.manualPrivateLinkServiceConnections,".to_string(),
        "  gatewayBackendPools = iff(type =~ 'microsoft.network/applicationgateways', properties.backendAddressPools, dynamic(null)),".to_string(),
        "  securityRules = iff(type =~ 'microsoft.network/networksecuritygroups', properties.securityRules, dynamic(null)),".to_string(),
        "  nodeResourceGroup = tostring(properties.nodeResourceGroup),".to_string(),
        "  layer4ListenerCount = iff(type =~ 'microsoft.network/applicationgateways', coalesce(array_length(properties.listeners), 0), long(null)),".to_string(),
        "  diskSizeGB = iff(type =~ 'microsoft.compute/disks', tolong(properties.diskSizeGB), long(null))".to_string(),
    ]
    .join("\n")
}

/// The subnets, read out of their virtual networks (`buildAzureSubnetQuery`): one row each,
/// shaped as the main query's rows are, with only what a subnet is. `mv-expand` names what it
/// expands first and its row limit last: Resource Graph refuses it the other way round.
pub fn build_subnet_query() -> String {
    [
        "Resources".to_string(),
        format!(
            "| where type =~ {}",
            kql_string_literal(&AZURE_VIRTUAL_NETWORK_TYPE.to_lowercase())
        ),
        format!("| mv-expand subnet = properties.subnets limit {RESOURCE_GRAPH_MAX_EXPANDED_ROWS}"),
        "| where isnotempty(tostring(subnet.id))".to_string(),
        format!(
            "| project id = tostring(subnet.id), name = strcat(name, '/', tostring(subnet.name)), type = {}, location, resourceGroup, subscriptionId,",
            kql_string_literal(&AZURE_SUBNET_TYPE.to_lowercase())
        ),
        "  provisioningState = tostring(subnet.properties.provisioningState),".to_string(),
        "  addressPrefix = tostring(subnet.properties.addressPrefix),".to_string(),
        "  addressPrefixes = subnet.properties.addressPrefixes,".to_string(),
        "  networkSecurityGroupId = tostring(subnet.properties.networkSecurityGroup.id),".to_string(),
        "  routeTableId = tostring(subnet.properties.routeTable.id),".to_string(),
        "  delegations = subnet.properties.delegations,".to_string(),
        format!("  {NETWORK_SUBNET_COUNT_FIELD} = array_length(properties.subnets)"),
    ]
    .join("\n")
}

// ---------------------------------------------------------------------------------------------
// One row, and the rows read together
// ---------------------------------------------------------------------------------------------

/// Text at a key of a row: text trimmed, else "".
fn text(row: &Value, key: &str) -> String {
    as_trimmed(row.get(key))
}

fn as_trimmed(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| trim_js(text).to_string())
        .unwrap_or_default()
}

fn as_list(value: Option<&Value>) -> &[Value] {
    value
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice)
}

/// The text at a dotted path of each entry of a list: ids out of an ARM array.
fn texts_at(list: &[Value], path: &str) -> Vec<String> {
    list.iter()
        .map(|entry| as_trimmed(read_path(entry, path)))
        .filter(|value| !value.is_empty())
        .collect()
}

fn segments(id: &str) -> Vec<&str> {
    id.split('/').filter(|part| !part.is_empty()).collect()
}

fn providers_index(segments: &[&str]) -> Option<usize> {
    segments
        .iter()
        .position(|part| part.eq_ignore_ascii_case("providers"))
}

/// The resource a sub-resource id belongs to (`getAzureOwningResourceId`):
/// ".../networkInterfaces/nic-1/ipConfigurations/ipconfig1" -> ".../networkInterfaces/nic-1".
pub fn owning_resource_id(id: &str) -> String {
    if AzureResourceId::parse(id).is_none() {
        return String::new();
    }
    let segments = segments(id);
    match providers_index(&segments) {
        Some(index) if segments.len() >= index + 4 => {
            format!("/{}", segments[..index + 4].join("/"))
        }
        _ => String::new(),
    }
}

/// A nested resource's parent (`getAzureParentResourceId`): ".../servers/sql-1/databases/orders"
/// is part of ".../servers/sql-1". "" for a top-level resource.
pub fn parent_resource_id(id: &str) -> String {
    let segments = segments(id);
    match providers_index(&segments) {
        Some(index) if segments.len() >= index + 6 => {
            format!("/{}", segments[..segments.len() - 2].join("/"))
        }
        _ => String::new(),
    }
}

/// The virtual network a subnet is in (`getAzureVirtualNetworkOfSubnet`); "" for anything that
/// is not a virtual network's subnet.
pub fn virtual_network_of_subnet(subnet_id: &str) -> String {
    if AzureResourceId::parse(subnet_id).is_none() {
        return String::new();
    }
    let segments = segments(trim_js(subnet_id));
    let length = segments.len();
    if length < 5
        || !segments[length - 2].eq_ignore_ascii_case("subnets")
        || !segments[length - 4].eq_ignore_ascii_case("virtualnetworks")
        || !segments[length - 5].eq_ignore_ascii_case("microsoft.network")
    {
        return String::new();
    }
    format!("/{}", segments[..length - 2].join("/"))
}

/// Where a resource runs, from the subnets it names: in each subnet, and in its virtual network.
fn placements_in(subnet_ids: &[String]) -> Vec<Relationship> {
    let mut relationships = Vec::new();
    for subnet in subnet_ids {
        relationships.push(Relationship::new(
            RelationshipKind::RunsIn,
            subnet.as_str(),
            Some(AZURE_SUBNET_TYPE),
        ));
        let network = virtual_network_of_subnet(subnet);
        if !network.is_empty() {
            relationships.push(Relationship::new(
                RelationshipKind::RunsIn,
                network,
                Some(AZURE_VIRTUAL_NETWORK_TYPE),
            ));
        }
    }
    relationships
}

/// A scale set's IP configurations, from every network interface it gives its instances.
fn scale_set_ip_configurations(row: &Value) -> Vec<Value> {
    as_list(row.get("networkInterfaceConfigurations"))
        .iter()
        .flat_map(|configuration| {
            as_list(read_path(configuration, "properties.ipConfigurations")).to_vec()
        })
        .collect()
}

/// Every subnet a row names, wherever its type keeps it.
fn subnets_of(row: &Value) -> Vec<String> {
    let mut subnets = Vec::new();
    subnets.extend(texts_at(
        as_list(row.get("ipConfigurations")),
        "properties.subnet.id",
    ));
    subnets.extend(texts_at(
        as_list(row.get("gatewayIPConfigurations")),
        "properties.subnet.id",
    ));
    subnets.extend(texts_at(
        as_list(row.get("frontendIPConfigurations")),
        "properties.subnet.id",
    ));
    subnets.push(text(row, "virtualNetworkSubnetId"));
    subnets.push(text(row, "subnetId"));
    subnets.extend(texts_at(
        as_list(row.get("agentPoolProfiles")),
        "vnetSubnetID",
    ));
    subnets.extend(texts_at(
        &scale_set_ip_configurations(row),
        "properties.subnet.id",
    ));
    subnets.push(text(row, "infrastructureSubnetId"));
    subnets.retain(|subnet| !subnet.is_empty());
    subnets
}

/// "443", "8000-8100", or the ranges joined: "80,443"; "" for every port.
fn ports_of(rule: &Value) -> String {
    let mut ranges = vec![as_trimmed(read_path(
        rule,
        "properties.destinationPortRange",
    ))];
    ranges.extend(
        as_list(read_path(rule, "properties.destinationPortRanges"))
            .iter()
            .map(|range| as_trimmed(Some(range))),
    );
    ranges.retain(|range| !range.is_empty() && range != "*");
    ranges.join(",")
}

/// Where a rule's traffic comes from or goes to: "Internet", "10.0.0.0/8, 10.1.0.0/16".
fn peers_of(rule: &Value, side: &str) -> String {
    let mut peers = vec![as_trimmed(read_path(
        rule,
        &format!("properties.{side}AddressPrefix"),
    ))];
    peers.extend(
        as_list(read_path(
            rule,
            &format!("properties.{side}AddressPrefixes"),
        ))
        .iter()
        .map(|prefix| as_trimmed(Some(prefix))),
    );
    peers.extend(
        texts_at(
            as_list(read_path(
                rule,
                &format!("properties.{side}ApplicationSecurityGroups"),
            )),
            "id",
        )
        .into_iter()
        .map(|id| id.rsplit('/').next().unwrap_or_default().to_string()),
    );
    peers.retain(|peer| !peer.is_empty());
    if peers.is_empty() {
        "*".to_string()
    } else {
        peers.join(", ")
    }
}

/// A network security group's rules of one direction, one line each, by priority, as the
/// portal reads them (`networkSecurityGroupRules`): "Allow tcp:443 from Internet (100)".
pub fn network_security_group_rules(rules: &[Value], direction: &str) -> Vec<String> {
    let mut lines: Vec<(f64, String)> = rules
        .iter()
        .filter(|rule| {
            as_trimmed(read_path(rule, "properties.direction")).to_lowercase()
                == direction.to_lowercase()
        })
        .map(|rule| {
            let access = Some(as_trimmed(read_path(rule, "properties.access")))
                .filter(|access| !access.is_empty())
                .unwrap_or_else(|| "Allow".to_string());
            let raw_protocol = as_trimmed(read_path(rule, "properties.protocol")).to_lowercase();
            let protocol = if raw_protocol.is_empty() || raw_protocol == "*" {
                "all".to_string()
            } else {
                raw_protocol
            };
            let ports = ports_of(rule);
            let peer = if direction == "Inbound" {
                format!("from {}", peers_of(rule, "source"))
            } else {
                format!("to {}", peers_of(rule, "destination"))
            };
            let priority_value = match read_path(rule, "properties.priority") {
                Some(Value::Number(number)) => Some(number.clone()),
                _ => None,
            };
            let priority = priority_value
                .as_ref()
                .and_then(serde_json::Number::as_f64)
                .unwrap_or(0.0);
            let target = if ports.is_empty() {
                protocol
            } else {
                format!("{protocol}:{ports}")
            };
            let order = match priority_value.filter(|_| priority != 0.0) {
                Some(number) => format!(" ({})", super::inventory::js_number_text(&number)),
                None => String::new(),
            };
            (priority, format!("{access} {target} {peer}{order}"))
        })
        .collect();
    // A stable sort by priority, as JavaScript's.
    lines.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
    lines.into_iter().map(|(_, line)| line).collect()
}

/// What a row's properties are worked out to, beside the ones projected as they are.
fn derived_properties_of(row: &Value) -> Map<String, Value> {
    let mut derived = Map::new();
    let row_type = text(row, "type").to_lowercase();
    if row_type == AZURE_NETWORK_SECURITY_GROUP_TYPE.to_lowercase() {
        let rules = as_list(row.get("securityRules"));
        derived.insert(
            "inbound".to_string(),
            json!(network_security_group_rules(rules, "Inbound")),
        );
        derived.insert(
            "outbound".to_string(),
            json!(network_security_group_rules(rules, "Outbound")),
        );
    }
    if row_type == AZURE_SUBNET_TYPE.to_lowercase() {
        derived.insert(
            "delegatedTo".to_string(),
            json!(texts_at(
                as_list(row.get("delegations")),
                "properties.serviceName"
            )),
        );
    }
    derived
}

fn relationships_of(row: &Value) -> Vec<Relationship> {
    let mut relationships: Vec<Relationship> = Vec::new();
    let id = text(row, "id");
    let parent = parent_resource_id(&id);
    let network = virtual_network_of_subnet(&id);
    let mut add = |kind: RelationshipKind, target: String, target_type: Option<&str>| {
        relationships.push(Relationship::new(kind, target, target_type));
    };

    // A subnet runs in its virtual network, as everything in it does.
    if !network.is_empty() {
        add(
            RelationshipKind::RunsIn,
            network,
            Some(AZURE_VIRTUAL_NETWORK_TYPE),
        );
    } else if !parent.is_empty() {
        add(RelationshipKind::PartOf, parent, None);
    }
    // A SQL database in an elastic pool shares the pool's compute and storage.
    let pool = text(row, "elasticPoolId");
    if !pool.is_empty() {
        add(
            RelationshipKind::PartOf,
            pool,
            Some("Microsoft.Sql/servers/elasticPools"),
        );
    }
    let managed_by = text(row, "managedBy");
    if !managed_by.is_empty() {
        add(RelationshipKind::AttachedTo, managed_by, None);
    }
    let plan = text(row, "serverFarmId");
    if !plan.is_empty() {
        add(
            RelationshipKind::PartOf,
            plan,
            Some("Microsoft.Web/serverFarms"),
        );
    }
    // A container app runs in its Container Apps environment.
    let environment = text(row, "managedEnvironmentId");
    if !environment.is_empty() {
        add(
            RelationshipKind::PartOf,
            environment,
            Some("Microsoft.App/managedEnvironments"),
        );
    }
    let virtual_machine = text(row, "virtualMachineId");
    if !virtual_machine.is_empty() {
        add(
            RelationshipKind::AttachedTo,
            virtual_machine,
            Some(AZURE_VIRTUAL_MACHINE_TYPE),
        );
    }
    // A private endpoint's own network interface, which Azure made for it.
    let private_endpoint = text(row, "privateEndpointId");
    if !private_endpoint.is_empty() {
        add(
            RelationshipKind::AttachedTo,
            private_endpoint,
            Some(AZURE_PRIVATE_ENDPOINT_TYPE),
        );
    }
    // A public IP names the interface or load balancer frontend it is on.
    let ip_configuration = owning_resource_id(&text(row, "ipConfigurationId"));
    if !ip_configuration.is_empty() {
        add(RelationshipKind::AttachedTo, ip_configuration, None);
    }
    // A public IP a NAT gateway sends its outbound traffic from.
    let nat_gateway = text(row, "natGatewayId");
    if !nat_gateway.is_empty() {
        add(
            RelationshipKind::AttachedTo,
            nat_gateway,
            Some("Microsoft.Network/natGateways"),
        );
    }
    // The subnets it runs in, and their virtual networks.
    relationships.extend(placements_in(&subnets_of(row)));
    // A NAT gateway is attached to the subnets whose outbound traffic it carries.
    for subnet in texts_at(as_list(row.get("natGatewaySubnets")), "id") {
        let network = virtual_network_of_subnet(&subnet);
        relationships.push(Relationship::new(
            RelationshipKind::AttachedTo,
            subnet,
            Some(AZURE_SUBNET_TYPE),
        ));
        if !network.is_empty() {
            relationships.push(Relationship::new(
                RelationshipKind::AttachedTo,
                network,
                Some(AZURE_VIRTUAL_NETWORK_TYPE),
            ));
        }
    }
    // The network security group on a network interface or a subnet, and on each interface a
    // scale set gives its instances.
    let mut groups = vec![text(row, "networkSecurityGroupId")];
    groups.extend(texts_at(
        as_list(row.get("networkInterfaceConfigurations")),
        "properties.networkSecurityGroup.id",
    ));
    for group in groups.into_iter().filter(|group| !group.is_empty()) {
        relationships.push(Relationship::new(
            RelationshipKind::ProtectedBy,
            group,
            Some(AZURE_NETWORK_SECURITY_GROUP_TYPE),
        ));
    }
    // A subnet's route table.
    let route_table = text(row, "routeTableId");
    if !route_table.is_empty() {
        relationships.push(Relationship::new(
            RelationshipKind::AttachedTo,
            route_table,
            Some("Microsoft.Network/routeTables"),
        ));
    }
    // A private endpoint sends traffic on to the service it is a private link to.
    let mut services = texts_at(
        as_list(row.get("privateLinkServiceConnections")),
        "properties.privateLinkServiceId",
    );
    services.extend(texts_at(
        as_list(row.get("manualPrivateLinkServiceConnections")),
        "properties.privateLinkServiceId",
    ));
    for service in services {
        relationships.push(Relationship::new(RelationshipKind::RoutesTo, service, None));
    }
    bound_relationships(&relationships)
}

fn endpoints_of(row: &Value) -> Vec<String> {
    let mut values: Vec<Option<&Value>> = ENDPOINT_FIELDS
        .iter()
        .map(|field| row.get(*field))
        .collect();
    if let Some(Value::Array(host_names)) = row.get("hostNames") {
        values.extend(host_names.iter().map(Some));
    }
    normalize_endpoints(values)
}

/// One Resource Graph row as an inventory item (`buildAzureInventoryItem`), or none when it
/// names no resource the metrics ingest would file metrics under.
pub fn build_inventory_item(row: &Value) -> Option<InventoryItem> {
    let id = text(row, "id");
    if id.is_empty() {
        return None;
    }
    let attributes: BTreeMap<String, String> = [
        ("azuremonitor.resource_id", id.clone()),
        ("azuremonitor.subscription_id", text(row, "subscriptionId")),
        ("name", text(row, "name")),
        ("location", text(row, "location")),
        ("resource_group", text(row, "resourceGroup")),
    ]
    .into_iter()
    .map(|(key, value)| (key.to_string(), value))
    .collect();
    let resource = MonitoredResource::of("azure_inventory", &attributes)?;
    let mut source = row.clone();
    if let Value::Object(fields) = &mut source {
        fields.extend(derived_properties_of(row));
    }
    let name = text(row, "name");
    Some(InventoryItem {
        resource,
        display_name: (!name.is_empty()).then_some(name),
        tags: normalize_tags(row.get("tags")),
        properties: pick_properties(&source, &AZURE_INVENTORY_PROPERTIES),
        relationships: relationships_of(row),
        endpoints: endpoints_of(row),
    })
}

/// One listed row with the item it made: what the reads across the rows start from.
struct ListedRow<'a> {
    id: String,
    row_type: String,
    row: &'a Value,
    item: InventoryItem,
}

/// The resource that owns each id, once: a pool's load balancer, an interface's VM.
fn owning_ids(ids: &[String]) -> Vec<String> {
    let mut owners: Vec<String> = Vec::new();
    for id in ids {
        let owner = owning_resource_id(id);
        if !owner.is_empty() && !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    owners
}

/// The load balancers and application gateways a network interface or a scale set is in the
/// backend pools of.
fn backend_pool_owners(listed: &ListedRow<'_>) -> (Vec<String>, Vec<String>) {
    let configurations: Vec<Value> = if listed.row_type == AZURE_SCALE_SET_TYPE.to_lowercase() {
        scale_set_ip_configurations(listed.row)
    } else {
        as_list(listed.row.get("ipConfigurations")).to_vec()
    };
    let mut load_balancer_pools = Vec::new();
    let mut gateway_pools = Vec::new();
    for configuration in &configurations {
        load_balancer_pools.extend(texts_at(
            as_list(read_path(
                configuration,
                "properties.loadBalancerBackendAddressPools",
            )),
            "id",
        ));
        gateway_pools.extend(texts_at(
            as_list(read_path(
                configuration,
                "properties.applicationGatewayBackendAddressPools",
            )),
            "id",
        ));
    }
    (owning_ids(&load_balancer_pools), owning_ids(&gateway_pools))
}

/// The hosts and addresses an application gateway's backend pools name, as written.
fn gateway_backend_addresses(row: &Value) -> Vec<String> {
    let mut addresses: Vec<String> = Vec::new();
    for pool in as_list(row.get("gatewayBackendPools")) {
        for address in as_list(read_path(pool, "properties.backendAddresses")) {
            let value = Some(as_trimmed(read_path(address, "fqdn")))
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| as_trimmed(read_path(address, "ipAddress")));
            if !value.is_empty() && !addresses.contains(&value) {
                addresses.push(value);
            }
        }
    }
    addresses
}

/// A subscription's rows as inventory items, with what only the rows read together say
/// (`buildAzureInventoryItems`):
///
/// - a virtual machine runs in the subnets and networks its interfaces run in, and is protected
///   by the security groups on them and on their subnets;
/// - an interface and a scale set are protected by the security group on each subnet they run
///   in, as Azure applies both;
/// - a load balancer also sends traffic to the virtual machine of each interface in its pools;
/// - a Kubernetes cluster's node scale sets and machines - the ones in its node resource group -
///   are part of it, and a cluster that names no subnet of its own runs where they do;
/// - a load balancer or an application gateway sends traffic to each interface and scale set in
///   its backend pools;
/// - an application gateway sends traffic to the one app that answers on a host its backend
///   pools name, or to the host or address as written.
pub fn build_inventory_items(rows: &[Value]) -> Vec<InventoryItem> {
    let listed: Vec<ListedRow<'_>> = rows
        .iter()
        .filter_map(|row| {
            Some(ListedRow {
                id: text(row, "id"),
                row_type: text(row, "type").to_lowercase(),
                item: build_inventory_item(row)?,
                row,
            })
        })
        .collect();
    let by_id: HashMap<String, usize> = listed
        .iter()
        .enumerate()
        .map(|(index, entry)| (entry.id.to_lowercase(), index))
        .collect();
    let mut added: HashMap<usize, Vec<Relationship>> = HashMap::new();
    let mut add = |index: Option<usize>, relationship: Relationship| {
        if let Some(index) = index {
            added.entry(index).or_default().push(relationship);
        }
    };
    let find = |id: &str| by_id.get(&id.to_lowercase()).copied();

    // The network security group on each subnet, by the subnet's id.
    let security_group_of_subnet: HashMap<String, String> = listed
        .iter()
        .filter(|entry| entry.row_type == AZURE_SUBNET_TYPE.to_lowercase())
        .filter_map(|entry| {
            let group = text(entry.row, "networkSecurityGroupId");
            (!group.is_empty()).then(|| (entry.id.to_lowercase(), group))
        })
        .collect();
    let subnet_guards = |relationships: &[Relationship]| -> Vec<Relationship> {
        relationships
            .iter()
            .filter(|relationship| {
                relationship.kind == RelationshipKind::RunsIn
                    && relationship.target_type.as_deref() == Some(AZURE_SUBNET_TYPE)
            })
            .filter_map(|relationship| {
                security_group_of_subnet
                    .get(&relationship.target.to_lowercase())
                    .map(|group| {
                        Relationship::new(
                            RelationshipKind::ProtectedBy,
                            group.as_str(),
                            Some(AZURE_NETWORK_SECURITY_GROUP_TYPE),
                        )
                    })
            })
            .collect()
    };

    // The clusters whose nodes each resource group holds: AKS's MC_ groups.
    let mut clusters_by_node_group: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, entry) in listed.iter().enumerate() {
        let node_group = text(entry.row, "nodeResourceGroup");
        if entry.row_type == AZURE_MANAGED_CLUSTER_TYPE.to_lowercase() && !node_group.is_empty() {
            let key = format!("{}|{node_group}", text(entry.row, "subscriptionId")).to_lowercase();
            clusters_by_node_group.entry(key).or_default().push(index);
        }
    }

    // The resources that answer on each host: an app behind a gateway.
    let mut by_host: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, entry) in listed.iter().enumerate() {
        for endpoint in &entry.item.endpoints {
            by_host.entry(endpoint.clone()).or_default().push(index);
        }
    }

    let interface_type = AZURE_NETWORK_INTERFACE_TYPE.to_lowercase();
    let scale_set_type = AZURE_SCALE_SET_TYPE.to_lowercase();
    for (index, entry) in listed.iter().enumerate() {
        if entry.row_type == interface_type || entry.row_type == scale_set_type {
            let target_type = if entry.row_type == scale_set_type {
                AZURE_SCALE_SET_TYPE
            } else {
                AZURE_NETWORK_INTERFACE_TYPE
            };
            let (load_balancers, gateways) = backend_pool_owners(entry);
            let machine = if entry.row_type == interface_type {
                find(&text(entry.row, "virtualMachineId"))
            } else {
                None
            };
            for balancer in load_balancers.iter().chain(gateways.iter()) {
                let owner = find(balancer);
                add(
                    owner,
                    Relationship::new(
                        RelationshipKind::RoutesTo,
                        entry.id.as_str(),
                        Some(target_type),
                    ),
                );
                // Through the interface, to the machine behind it.
                if let (Some(machine), Some(owner)) = (machine, owner) {
                    if listed[owner].row_type == AZURE_LOAD_BALANCER_TYPE.to_lowercase() {
                        add(
                            Some(owner),
                            Relationship::new(
                                RelationshipKind::RoutesTo,
                                listed[machine].id.as_str(),
                                Some(AZURE_VIRTUAL_MACHINE_TYPE),
                            ),
                        );
                    }
                }
            }
            // Guarded by the security group on each subnet it runs in, too.
            for guard in subnet_guards(&entry.item.relationships) {
                add(Some(index), guard);
            }
        }

        // A virtual machine runs where the interfaces attached to it do, and is guarded by what
        // guards them: the security groups on the interfaces and on their subnets.
        if entry.row_type == interface_type {
            let machine = find(&text(entry.row, "virtualMachineId"));
            for relationship in &entry.item.relationships {
                let placed = relationship.kind == RelationshipKind::RunsIn
                    && matches!(
                        relationship.target_type.as_deref(),
                        Some(AZURE_SUBNET_TYPE | AZURE_VIRTUAL_NETWORK_TYPE)
                    );
                let guarded = relationship.kind == RelationshipKind::ProtectedBy
                    && relationship.target_type.as_deref()
                        == Some(AZURE_NETWORK_SECURITY_GROUP_TYPE);
                if placed || guarded {
                    add(machine, relationship.clone());
                }
            }
            for guard in subnet_guards(&entry.item.relationships) {
                add(machine, guard);
            }
        }

        // A cluster's node scale sets and machines are part of it.
        if entry.row_type == scale_set_type
            || entry.row_type == AZURE_VIRTUAL_MACHINE_TYPE.to_lowercase()
        {
            let key = format!(
                "{}|{}",
                text(entry.row, "subscriptionId"),
                text(entry.row, "resourceGroup")
            )
            .to_lowercase();
            // One cluster's node resource group: never a guess between two.
            if let Some([cluster]) = clusters_by_node_group.get(&key).map(Vec::as_slice) {
                let cluster = *cluster;
                add(
                    Some(index),
                    Relationship::new(
                        RelationshipKind::PartOf,
                        listed[cluster].id.as_str(),
                        Some(AZURE_MANAGED_CLUSTER_TYPE),
                    ),
                );
                // A cluster on a network AKS made for it runs where its nodes do.
                let own = listed[cluster]
                    .item
                    .relationships
                    .iter()
                    .any(|relationship| relationship.kind == RelationshipKind::RunsIn);
                if !own {
                    for relationship in &entry.item.relationships {
                        if relationship.kind == RelationshipKind::RunsIn {
                            add(Some(cluster), relationship.clone());
                        }
                    }
                }
            }
        }

        if entry.row_type == AZURE_APPLICATION_GATEWAY_TYPE.to_lowercase() {
            for address in gateway_backend_addresses(entry.row) {
                let answering = by_host
                    .get(&normalize_host(Some(&Value::from(address.as_str()))))
                    .map_or(&[][..], Vec::as_slice);
                // One app answers on it: the gateway sends to that app, never a guess.
                if let [only] = answering {
                    if *only != index {
                        add(
                            Some(index),
                            Relationship::new(
                                RelationshipKind::RoutesTo,
                                listed[*only].id.as_str(),
                                Some(listed[*only].item.resource.resource_type.as_str()),
                            ),
                        );
                        continue;
                    }
                }
                add(
                    Some(index),
                    Relationship::new(RelationshipKind::RoutesTo, address, None),
                );
            }
        }
    }

    listed
        .into_iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut item = entry.item;
            if let Some(more) = added.remove(&index) {
                let mut all = item.relationships;
                all.extend(more);
                item.relationships = bound_relationships(&all);
            }
            item
        })
        .collect()
}

/// The virtual networks whose subnets the subnet query could not all list, each once, by its
/// name, with how many it holds: the most first (`getAzureNetworksPastExpandedRows`).
pub fn networks_past_expanded_rows(rows: &[Value]) -> Vec<(String, i64)> {
    let mut networks: BTreeMap<String, (String, i64)> = BTreeMap::new();
    for row in rows {
        let Some(subnets) = row.get(NETWORK_SUBNET_COUNT_FIELD).and_then(Value::as_i64) else {
            continue;
        };
        if subnets <= RESOURCE_GRAPH_MAX_EXPANDED_ROWS {
            continue;
        }
        let id = text(row, "id");
        let network = Some(parent_resource_id(&id))
            .filter(|network| !network.is_empty())
            .unwrap_or(id);
        // A subnet row is named "<network>/<subnet>".
        let row_name = text(row, "name");
        let name = row_name
            .split('/')
            .next()
            .filter(|name| !name.is_empty())
            .map_or_else(|| network.clone(), str::to_string);
        networks.insert(network.to_lowercase(), (name, subnets));
    }
    let mut networks: Vec<(String, i64)> = networks.into_values().collect();
    networks.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| crate::cloud_budgets::words::locale_order(&a.0, &b.0))
    });
    networks
}

/// What an inventory says of the networks whose subnets were not all listed
/// (`describeAzureNetworksPastExpandedRows`).
pub fn describe_networks_past_expanded_rows(networks: &[(String, i64)]) -> String {
    let most = RESOURCE_GRAPH_MAX_EXPANDED_ROWS;
    let why = "the most Resource Graph lists of one network";
    match networks {
        [] => String::new(),
        [(name, subnets)] => format!(
            "The virtual network {name} has {subnets} subnets: the first {most} are listed, {why}."
        ),
        _ => {
            let named = networks
                .iter()
                .take(MAX_NAMED_NETWORKS)
                .map(|(name, subnets)| format!("{name} {subnets}"))
                .collect::<Vec<_>>()
                .join(", ");
            let more = if networks.len() > MAX_NAMED_NETWORKS {
                format!(" and {} more", networks.len() - MAX_NAMED_NETWORKS)
            } else {
                String::new()
            };
            format!(
                "{} virtual networks have more than {most} subnets ({named}{more}): the first {most} of each are listed, {why}.",
                networks.len()
            )
        }
    }
}

/// The resources a listing found that Azure Monitor keeps no metrics of, as their lowercased
/// ARM ids: the network interfaces of private endpoints (`getAzureResourcesWithoutMetrics`).
pub fn resources_without_metrics(rows: &[Value]) -> Vec<String> {
    rows.iter()
        .filter(|row| {
            !text(row, "id").is_empty()
                && text(row, "type").to_lowercase() == AZURE_NETWORK_INTERFACE_TYPE.to_lowercase()
                && !text(row, "privateEndpointId").is_empty()
        })
        .map(|row| text(row, "id").to_lowercase())
        .collect()
}

/// The resources a connection keeps as having no metrics, read defensively and in the order
/// they were kept (`readAzureResourcesWithoutMetrics`; the reads take them as
/// `azure_metric_memory::read_resources_without_metrics`).
fn kept_without_metrics(kept: Option<&Value>) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in as_list(kept) {
        if let Some(id) = id.as_str().map(trim_js).filter(|id| !id.is_empty()) {
            let id = id.to_lowercase();
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids
}

/// What a connection keeps after an inventory (`keepAzureResourcesWithoutMetrics`): what it
/// found, where it listed every resource - one it no longer finds is read again - and what it
/// found added to what was kept where it stopped part way, at most
/// [`AZURE_MAX_RESOURCES_WITHOUT_METRICS`].
pub fn keep_resources_without_metrics(
    kept: Option<&Value>,
    found: &[String],
    is_complete: bool,
) -> Vec<String> {
    let mut ids = kept_without_metrics(Some(&json!(found)));
    if !is_complete {
        for id in kept_without_metrics(kept) {
            if !ids.contains(&id) {
                ids.push(id);
            }
        }
    }
    ids.truncate(AZURE_MAX_RESOURCES_WITHOUT_METRICS);
    ids
}

// ---------------------------------------------------------------------------------------------
// The calls
// ---------------------------------------------------------------------------------------------

/// What an Azure listing is read with.
pub(crate) struct Arm<'a> {
    clouds: &'a Clouds,
    /// The connection is in Azure Government.
    us_government: bool,
    management: String,
    token: String,
    secret: String,
    budget: &'a ReadBudget,
}

/// The marker of a listing that stopped at its budget.
const BUDGET_SPENT: &str = "The inventory's budget is spent.";

fn budget_spent() -> CloudError {
    CloudError {
        message: BUDGET_SPENT.to_string(),
        kind: FailureKind::Other,
        status: None,
        body: String::new(),
    }
}

/// Whether a listing stopped at its budget (`CloudReadBudgetSpent`).
pub fn is_budget_spent(error: &CloudError) -> bool {
    error.status.is_none() && error.message == BUDGET_SPENT
}

impl<'a> Arm<'a> {
    /// Signed in to Resource Manager with the connection's app.
    pub(crate) async fn signed_in(
        clouds: &'a Clouds,
        settings: &ConnectionSettings,
        budget: &'a ReadBudget,
    ) -> Result<Arm<'a>, CloudError> {
        let us_government = settings.is_azure_government()?;
        let token = sign_in(clouds, settings, us_government).await?;
        Ok(Arm {
            clouds,
            us_government,
            management: clouds.endpoints.azure_management(us_government),
            token,
            secret: settings.secret_text("clientSecret"),
            budget,
        })
    }

    /// The subscriptions a read reads (`getSubscriptions`): the ones the connection names, or
    /// every one the app may read that is not disabled or deleted.
    pub(crate) async fn subscriptions(
        &self,
        settings: &ConnectionSettings,
    ) -> Result<Vec<String>, CloudError> {
        let named = split_list(&settings.config_text("subscriptionIds"));
        if !named.is_empty() {
            return Ok(named);
        }
        Ok(self
            .list_subscriptions()
            .await?
            .into_iter()
            .filter(|(_, _, state)| is_in_use(state))
            .map(|(id, _, _)| id)
            .collect())
    }

    /// A subscription's Activity Log between `start` and `end`, every page to Azure's last or
    /// fifty (`listActivityLog`, `listPagedWithEnd`): the events, and whether every page was read.
    pub(super) async fn list_activity_log(
        &self,
        subscription_id: &str,
        start: &str,
        end: &str,
    ) -> Result<(Vec<Value>, bool), CloudError> {
        if !is_guid(trim_js(subscription_id)) {
            return Err(CloudError::settings(
                "Subscription ID must be a GUID such as 00000000-0000-0000-0000-000000000000.",
            ));
        }
        let encode = |text: &str| {
            percent_encoding::utf8_percent_encode(text, crate::cloud_savings::cloud::URI_COMPONENT)
                .to_string()
        };
        let filter = format!("eventTimestamp ge '{start}' and eventTimestamp le '{end}'");
        let first = format!(
            "{}/subscriptions/{}/providers/Microsoft.Insights/eventtypes/management/values?api-version={}&%24filter={}&%24select={}",
            self.management,
            encode(trim_js(subscription_id)),
            super::azure_changes::AZURE_ACTIVITY_LOG_API_VERSION,
            encode(&filter),
            encode(super::azure_changes::ACTIVITY_LOG_FIELDS),
        );
        self.list_all(&first, "activity log request").await
    }

    /// The management host's address (`getManagementBaseUrl`).
    pub(crate) fn management(&self) -> &str {
        &self.management
    }

    /// What Cost Management is asked with on this sign-in, paced by the tenant's quotas
    /// (`AzureCostReader`).
    pub(crate) fn cost_management(
        &self,
        settings: &ConnectionSettings,
    ) -> crate::cloud_costs::azure_pacing::Management {
        crate::cloud_costs::azure_pacing::Management {
            base: self.management.clone(),
            token: self.token.clone(),
            secret: self.secret.clone(),
            tenant_key: format!(
                "{}|{}",
                if self.us_government {
                    "usgov"
                } else {
                    "public"
                },
                settings.config_text("tenantId").trim().to_lowercase()
            ),
        }
    }

    /// Every page of a listing on the management host, to its last or fifty (`listAll`,
    /// `listPagedWithEnd`): the items, and whether every page was read. A `nextLink` to another
    /// host is not followed with the token.
    pub(crate) async fn list_all(
        &self,
        first: &str,
        step: &str,
    ) -> Result<(Vec<Value>, bool), CloudError> {
        let host_of = |url: &str| {
            reqwest::Url::parse(url).ok().and_then(|url| {
                url.host_str()
                    .map(|host| (host.to_string(), url.port_or_known_default()))
            })
        };
        let management_host = host_of(&self.management);
        let mut items = Vec::new();
        let mut url = first.to_string();
        for _ in 0..LIST_MAX_PAGES {
            let answer = self.send(&url, None, step).await?;
            items.extend(as_list(answer.get("value")).iter().cloned());
            let next = as_trimmed(answer.get("nextLink"));
            if next.is_empty() || next == url {
                return Ok((items, true));
            }
            let next_host = host_of(&next);
            if next_host.is_none() || next_host != management_host {
                return Ok((items, true));
            }
            url = next;
        }
        Ok((items, false))
    }

    /// One call on the management host, signed in as the app, from the listing's budget, sent
    /// again while Azure answers "not now" (`withCloudRetries`).
    async fn send(&self, url: &str, body: Option<&Value>, step: &str) -> Result<Value, CloudError> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            if self.budget.spend().is_err() {
                return Err(budget_spent());
            }
            let request = match body {
                Some(body) => self
                    .clouds
                    .http
                    .post(url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
                None => self.clouds.http.get(url),
            };
            let response = match request
                .bearer_auth(&self.token)
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
            {
                Ok(response) => response,
                Err(error) => return Err(CloudError::unreachable(PROVIDER_TITLE, step, &error)),
            };
            let status = response.status().as_u16();
            let retry_after = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_secs);
            let text = response.text().await.unwrap_or_default();
            if (200..300).contains(&status) {
                return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
            }
            if matches!(status, 429 | 502 | 503 | 504 | 529) && attempt < self.clouds.attempts {
                self.clouds.pause_as_asked(attempt, retry_after).await;
                continue;
            }
            let said = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|body| {
                    body.get("error")
                        .and_then(|error| error.get("message"))
                        .and_then(Value::as_str)
                        .map(str::to_string)
                })
                .unwrap_or_default();
            let secrets = [self.secret.as_str(), self.token.as_str()];
            return Err(CloudError::from_status(
                scrub(
                    &format!("{PROVIDER_TITLE} {step} failed with HTTP {status}: {said}"),
                    &secrets,
                ),
                status,
                scrub(&text, &secrets),
            ));
        }
    }

    /// Every subscription the app may read, with what Azure calls it and its state
    /// (`listSubscriptions`); `nextLink` is followed on the management host only.
    async fn list_subscriptions(&self) -> Result<Vec<(String, String, String)>, CloudError> {
        let mut url = format!(
            "{}/subscriptions?api-version={SUBSCRIPTIONS_API_VERSION}",
            self.management
        );
        let management_host = reqwest::Url::parse(&url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string));
        let mut subscriptions = Vec::new();
        for _ in 0..SUBSCRIPTIONS_MAX_PAGES {
            let answer = self.send(&url, None, "subscriptions request").await?;
            for subscription in as_list(answer.get("value")) {
                let id = as_trimmed(subscription.get("subscriptionId"));
                if !id.is_empty() {
                    subscriptions.push((
                        id,
                        as_trimmed(subscription.get("displayName")),
                        as_trimmed(subscription.get("state")),
                    ));
                }
            }
            let next = as_trimmed(answer.get("nextLink"));
            let next_host = reqwest::Url::parse(&next)
                .ok()
                .and_then(|next| next.host_str().map(str::to_string));
            if next.is_empty() || next == url || next_host != management_host {
                break;
            }
            url = next;
        }
        Ok(subscriptions)
    }

    /// A Resource Graph query over the subscriptions, page by page (`queryResourceGraph`):
    /// `complete` is false when it stopped at its last page.
    async fn query_resource_graph(
        &self,
        subscription_ids: &[String],
        query: &str,
    ) -> Result<(Vec<Value>, bool), CloudError> {
        let url = format!(
            "{}/providers/Microsoft.ResourceGraph/resources?api-version={RESOURCE_GRAPH_API_VERSION}",
            self.management
        );
        let subscriptions: Vec<String> = subscription_ids
            .iter()
            .map(|id| trim_js(id).to_string())
            .collect();
        let mut rows = Vec::new();
        let mut skip_token = String::new();
        for _ in 0..RESOURCE_GRAPH_MAX_PAGES {
            let mut options =
                json!({ "$top": RESOURCE_GRAPH_PAGE_SIZE, "resultFormat": "objectArray" });
            if !skip_token.is_empty() {
                options["$skipToken"] = Value::from(skip_token.as_str());
            }
            let body =
                json!({ "subscriptions": subscriptions, "query": query, "options": options });
            let answer = self.send(&url, Some(&body), "resource graph query").await?;
            rows.extend(as_list(answer.get("data")).iter().map(|row| {
                if row.is_object() {
                    row.clone()
                } else {
                    json!({})
                }
            }));
            let next = as_trimmed(answer.get("$skipToken"));
            if next.is_empty() || next == skip_token {
                return Ok((rows, true));
            }
            skip_token = next;
        }
        Ok((rows, false))
    }
}

/// The subscriptions' inventory (`AzureCloudConnector.readInventory`): one Resource Graph query
/// over the subscriptions read, with each subscription named as Azure names it, and the subnets
/// out of their virtual networks. Keeps, on `state`, the network interfaces of private
/// endpoints, which the reads never ask metrics of (`azureResourcesWithoutMetrics`).
pub async fn read_inventory(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
) -> Result<InventoryResult, CloudError> {
    list_inventory(clouds, settings, state, budget)
        .await
        .map_err(explain_expired_secret)
}

async fn list_inventory(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    state: &mut Map<String, Value>,
    budget: &ReadBudget,
) -> Result<InventoryResult, CloudError> {
    let arm = Arm::signed_in(clouds, settings, budget).await?;

    // The subscriptions to read: the ones the connection names, or every enabled one. Resource
    // Graph leaves out what the app may not read without a word, so those that the connection
    // names are looked up in Azure's list of what the app can read.
    let named = split_list(&settings.config_text("subscriptionIds"));
    // Resource Graph is asked of GUIDs alone (`EntraTokenClient.validateGuid`).
    if named.iter().any(|id| !is_guid(trim_js(id))) {
        return Err(CloudError::settings(
            "Each subscription must be a GUID such as 00000000-0000-0000-0000-000000000000.",
        ));
    }
    let mut warnings = Vec::new();
    let listed = match arm.list_subscriptions().await {
        Ok(listed) => Some(listed),
        Err(error) if named.is_empty() || is_budget_spent(&error) => return Err(error),
        Err(error) => {
            warnings.push(format!(
                "Could not list the subscriptions the app may read, so nothing is taken for deleted this time: {}",
                error.message
            ));
            None
        }
    };
    let (readable, not_read) = match &listed {
        None => (named, Vec::new()),
        Some(listed) if named.is_empty() => {
            let in_use = listed.iter().filter(|(_, _, state)| is_in_use(state));
            (in_use.map(|(id, _, _)| id.clone()).collect(), Vec::new())
        }
        Some(listed) => part_by_access(&named, listed),
    };
    if listed.is_some() {
        keep_not_read(state, &not_read);
    }
    warnings.extend(not_read_warning(&not_read));
    let subscription_ids: Vec<String> = readable.iter().take(MAX_SUBSCRIPTIONS).cloned().collect();
    let names: HashMap<String, String> = listed
        .iter()
        .flatten()
        .filter(|(id, name, _)| !name.is_empty() && name != id)
        .map(|(id, name, _)| (id.to_lowercase(), name.clone()))
        .collect();

    let (rows, complete) = if subscription_ids.is_empty() {
        (Vec::new(), true)
    } else {
        arm.query_resource_graph(&subscription_ids, &build_inventory_query())
            .await?
    };

    // The subnets, out of their virtual networks. A query that fails leaves them unlisted -
    // never taken for gone - and the rest of the inventory as it is.
    let mut subnets: (Vec<Value>, bool) = (Vec::new(), subscription_ids.is_empty());
    let mut subnet_warnings: Vec<String> = Vec::new();
    if !subscription_ids.is_empty() {
        match arm
            .query_resource_graph(&subscription_ids, &build_subnet_query())
            .await
        {
            Ok(listed) => subnets = listed,
            Err(error) if is_budget_spent(&error) || error.kind == FailureKind::Authentication => {
                return Err(error)
            }
            Err(error) => {
                subnet_warnings.push(format!("Could not list the subnets: {}", error.message))
            }
        }
    }
    // A network of more subnets than Resource Graph expands of one row has the rest unlisted:
    // none of its subnets is taken for gone.
    let crowded = networks_past_expanded_rows(&subnets.0);
    if !crowded.is_empty() {
        subnets.1 = false;
        subnet_warnings.push(describe_networks_past_expanded_rows(&crowded));
    }

    // Read together: a VM runs where its interfaces do, a pool's balancer sends to them.
    let mut all_rows = rows.clone();
    all_rows.extend(subnets.0.iter().cloned());
    let items = build_inventory_items(&all_rows);

    // The network interfaces of private endpoints, which Azure Monitor keeps no metrics of.
    let kept = keep_resources_without_metrics(
        state.get("azureResourcesWithoutMetrics"),
        &resources_without_metrics(&rows),
        complete,
    );
    state.insert("azureResourcesWithoutMetrics".to_string(), json!(kept));

    let mut known_types: Vec<String> = AZURE_RESOURCE_TYPES
        .iter()
        .chain(AZURE_INVENTORY_ONLY_QUERY_TYPES.iter())
        .map(|resource_type| resource_type.to_string())
        .collect();
    if subnets.1 {
        known_types.push(AZURE_SUBNET_TYPE.to_string());
    }

    // What the listing speaks for: a resource of these that it does not have is gone.
    let in_full = match &listed {
        Some(listed) if complete => read_in_full(state, &subscription_ids, listed, &rows),
        _ => Vec::new(),
    };

    if readable.len() > MAX_SUBSCRIPTIONS {
        warnings.push(format!(
            "The app may read {} subscriptions: the first {MAX_SUBSCRIPTIONS} are listed. Name the ones to read under Subscriptions.",
            readable.len()
        ));
    }
    if !complete {
        warnings.push(
            "The subscriptions have more resources than one inventory lists: the rest are listed next time."
                .to_string(),
        );
    }
    warnings.extend(subnet_warnings);

    Ok(InventoryResult {
        accounts: subscription_ids
            .iter()
            .map(|id| InventoryAccount {
                account_id: id.clone(),
                name: names.get(&id.to_lowercase()).cloned(),
                complete: in_full.contains(id),
                types_not_listed: if subnets.1 {
                    Vec::new()
                } else {
                    vec![AZURE_SUBNET_TYPE.to_string()]
                },
            })
            .collect(),
        items,
        completely_listed: in_full
            .into_iter()
            .map(|account_id| CompleteListing {
                account_id,
                resource_types: known_types.clone(),
                regions: None,
            })
            .collect(),
        warnings,
        complete,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Bytes;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What Node's `AzureInventory.ts` made of Resource Graph rows (at `9d77202ce4e`, by a script
    /// run against it): the queries, every item with its identity, tags, properties,
    /// relationships, endpoints and fingerprint, and the helpers' answers.
    const NODE: &str = include_str!("fixtures/node_azure_inventory.json");

    fn node() -> Result<Value, serde_json::Error> {
        serde_json::from_str(NODE)
    }

    #[test]
    fn the_queries_are_nodes_word_for_word() -> TestResult {
        let node = node()?;
        assert_eq!(
            build_inventory_query(),
            node["inventoryQuery"].as_str().unwrap_or_default()
        );
        assert_eq!(
            build_subnet_query(),
            node["subnetQuery"].as_str().unwrap_or_default()
        );
        Ok(())
    }

    #[test]
    fn every_row_becomes_the_item_node_made_of_it() -> TestResult {
        let node = node()?;
        let rows = node["rows"].as_array().ok_or("no rows")?;
        let items = build_inventory_items(rows);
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
    fn the_helpers_answer_as_nodes_did() -> TestResult {
        let node = node()?;
        let rows = node["rows"].as_array().ok_or("no rows")?;
        assert_eq!(
            json!(resources_without_metrics(rows)),
            node["withoutMetrics"]
        );
        let crowded = networks_past_expanded_rows(rows);
        assert_eq!(
            json!(crowded
                .iter()
                .map(|(name, subnets)| json!({ "name": name, "subnets": subnets }))
                .collect::<Vec<_>>()),
            node["crowded"]
        );
        assert_eq!(
            describe_networks_past_expanded_rows(&crowded),
            node["describeOne"].as_str().unwrap_or_default()
        );
        let many: Vec<(String, i64)> = (0..7).map(|i| (format!("net-{i}"), 2001 + i)).collect();
        assert_eq!(
            describe_networks_past_expanded_rows(&many),
            node["describeMany"].as_str().unwrap_or_default()
        );
        assert_eq!(
            describe_networks_past_expanded_rows(&many[..2]),
            node["describeTwo"].as_str().unwrap_or_default()
        );
        for case in node["literals"].as_array().ok_or("no literals")? {
            assert_eq!(
                kql_string_literal(case[0].as_str().unwrap_or_default()),
                case[1].as_str().unwrap_or_default()
            );
        }
        for (key, answer) in [
            ("owning", owning_resource_id as fn(&str) -> String),
            ("parents", parent_resource_id),
            ("networks", virtual_network_of_subnet),
        ] {
            for case in node[key].as_array().ok_or("no cases")? {
                assert_eq!(
                    answer(case[0].as_str().unwrap_or_default()),
                    case[1].as_str().unwrap_or_default(),
                    "{key} {}",
                    case[0]
                );
            }
        }
        Ok(())
    }

    #[test]
    fn the_types_listed_are_the_catalogs() {
        for resource_type in AZURE_RESOURCE_TYPES
            .iter()
            .chain(AZURE_INVENTORY_ONLY_QUERY_TYPES.iter())
            .chain([AZURE_SUBNET_TYPE].iter())
        {
            assert!(
                ou_telemetry::discovery::cloud_monitored::is_catalogued_type(
                    "azure",
                    resource_type
                ),
                "{resource_type}"
            );
        }
    }

    #[test]
    fn what_has_no_metrics_is_kept_until_a_full_listing_no_longer_finds_it() {
        let kept = json!(["/A", "/b "]);
        assert_eq!(
            keep_resources_without_metrics(Some(&kept), &["/C".to_string()], true),
            vec!["/c".to_string()]
        );
        assert_eq!(
            keep_resources_without_metrics(
                Some(&kept),
                &["/C".to_string(), "/a".to_string()],
                false
            ),
            vec!["/c".to_string(), "/a".to_string(), "/b".to_string()]
        );
        assert_eq!(describe_networks_past_expanded_rows(&[]), "");
        assert!(is_budget_spent(&budget_spent()));
        assert!(!is_budget_spent(&CloudError::settings("other")));
    }

    #[tokio::test]
    async fn coverage_push_azure_inventory_local_server() -> TestResult {
        let sub1 = "11111111-1111-1111-1111-111111111111";
        let sub2 = "22222222-2222-2222-2222-222222222222";
        let rg_calls = Arc::new(AtomicUsize::new(0));
        let rg_calls_ref = Arc::clone(&rg_calls);
        let base_slot = Arc::new(parking_lot::Mutex::new(String::new()));
        let base_slot_ref = Arc::clone(&base_slot);

        let app = Router::new().fallback(any(move |uri: axum::http::Uri, body: Bytes| {
            let rg_calls = Arc::clone(&rg_calls_ref);
            let base_slot = Arc::clone(&base_slot_ref);
            async move {
                let path = uri.path().to_string();
                let query = uri.query().unwrap_or_default().to_string();
                let body_str = String::from_utf8_lossy(&body).to_string();
                let base = base_slot.lock().clone();

                // Entra token
                if path.contains("/azure-login/") {
                    return (
                        StatusCode::OK,
                        json!({"access_token": "secret-tok", "expires_in": 3600}).to_string(),
                    );
                }
                // Subscriptions with pagination + disabled/deleted filtering + foreign nextLink
                if path == "/azure/subscriptions" {
                    if query.contains("page=2") {
                        return (
                            StatusCode::OK,
                            json!({
                                "value": [
                                    {"subscriptionId": sub2, "displayName": "DisabledSub", "state": "Disabled"},
                                    {"subscriptionId": "", "displayName": "Blank", "state": "Enabled"}
                                ],
                                "nextLink": "https://evil.example.com/steal"
                            })
                            .to_string(),
                        );
                    }
                    return (
                        StatusCode::OK,
                        json!({
                            "value": [
                                {"subscriptionId": sub1, "displayName": "ProdSub", "state": "Enabled"}
                            ],
                            "nextLink": format!("{base}/azure/subscriptions?page=2")
                        })
                        .to_string(),
                    );
                }
                // Activity log (paged + foreign nextLink stop)
                if path.contains("/eventtypes/management/values") {
                    if query.contains("page=2") {
                        return (
                            StatusCode::OK,
                            json!({"value": [{"id": "ev2"}], "nextLink": "https://other.host/p3"}).to_string(),
                        );
                    }
                    return (
                        StatusCode::OK,
                        json!({"value": [{"id": "ev1"}], "nextLink": format!("{base}{path}?page=2")}).to_string(),
                    );
                }
                // Resource Graph
                if path.contains("/Microsoft.ResourceGraph/resources") {
                    let n = rg_calls.fetch_add(1, Ordering::Relaxed);
                    // First call triggers 429 retry!
                    if n == 0 {
                        return (StatusCode::TOO_MANY_REQUESTS, r#"{"error":{"message":"slow down"}}"#.to_string());
                    }
                    if body_str.contains("mv-expand subnet") {
                        if body_str.contains(sub2) {
                            return (StatusCode::INTERNAL_SERVER_ERROR, r#"{"error":{"message":"subnet query failed secret-tok"}}"#.to_string());
                        }
                        return (
                            StatusCode::OK,
                            json!({
                                "data": [
                                    {
                                        "id": format!("/subscriptions/{sub1}/resourceGroups/rg/providers/Microsoft.Network/virtualNetworks/vnet1/subnets/s1"),
                                        "name": "vnet1/s1",
                                        "type": "microsoft.network/virtualnetworks/subnets",
                                        "location": "eastus",
                                        "resourceGroup": "rg",
                                        "subscriptionId": sub1,
                                        "networkSubnetCount": 2005
                                    }
                                ]
                            })
                            .to_string(),
                        );
                    }
                    // Main inventory query: 2 pages via $skipToken + non-object row
                    if !body_str.contains("$skipToken") {
                        return (
                            StatusCode::OK,
                            json!({
                                "data": [
                                    {
                                        "id": format!("/subscriptions/{sub1}/resourceGroups/rg/providers/Microsoft.Network/networkInterfaces/nic-pe"),
                                        "name": "nic-pe",
                                        "type": "microsoft.network/networkinterfaces",
                                        "location": "eastus",
                                        "resourceGroup": "rg",
                                        "subscriptionId": sub1,
                                        "privateEndpointId": "/subscriptions/x/pe/1"
                                    },
                                    "not-an-object"
                                ],
                                "$skipToken": "tok-2"
                            })
                            .to_string(),
                        );
                    }
                    return (StatusCode::OK, json!({"data": []}).to_string());
                }
                (StatusCode::NOT_FOUND, r#"{"error":{"message":"not found"}}"#.to_string())
            }
        }));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let base = format!("http://{addr}");
        *base_slot.lock() = base.clone();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let clouds = Clouds::local(
            &base,
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let make_settings = |cfg: Value| ConnectionSettings {
            project_id: uuid::Uuid::new_v4(),
            connection_id: uuid::Uuid::new_v4(),
            provider: "azure".to_string(),
            config: cfg.as_object().cloned().unwrap_or_default(),
            secrets: json!({"clientSecret": "my-secret"})
                .as_object()
                .cloned()
                .unwrap_or_default(),
        };
        let settings_auto = make_settings(json!({"tenantId": sub1, "clientId": sub2}));
        let budget = ReadBudget::new(50, std::time::Duration::from_secs(60));

        // 1. Auto-discovered subscriptions + 429 retry + $skipToken + crowded subnet warning
        let mut state = Map::new();
        let inv = read_inventory(&clouds, &settings_auto, &mut state, &budget)
            .await
            .map_err(|e| e.message)?;
        assert_eq!(inv.accounts.len(), 1);
        assert_eq!(inv.accounts[0].name.as_deref(), Some("ProdSub"));
        assert!(!inv.warnings.is_empty());
        assert!(state.get("azureResourcesWithoutMetrics").is_some());

        // 2. Named subscription where subnet query returns 500 -> scrubbed warning, inventory succeeds
        let settings_named =
            make_settings(json!({"tenantId": sub1, "clientId": sub2, "subscriptionIds": sub2}));
        let inv2 = read_inventory(&clouds, &settings_named, &mut state, &budget)
            .await
            .map_err(|e| e.message)?;
        assert!(!inv2.warnings.is_empty());
        assert!(!inv2.warnings[0].contains("secret-tok"));

        // 3. Invalid GUID fails with Settings error
        let settings_bad = make_settings(
            json!({"tenantId": sub1, "clientId": sub2, "subscriptionIds": "not-a-guid"}),
        );
        assert!(read_inventory(&clouds, &settings_bad, &mut state, &budget)
            .await
            .is_err());

        // 4. Arm helper methods: signed_in, subscriptions, management, cost_management, list_activity_log (valid + bad GUID), budget spent
        let arm = Arm::signed_in(&clouds, &settings_auto, &budget)
            .await
            .map_err(|e| e.message)?;
        assert!(!arm.management().is_empty());
        let _cm = arm.cost_management(&settings_auto);
        let elsewhere = Arm::signed_in(
            &clouds,
            &make_settings(json!({"tenantId": sub1, "clientId": sub2, "cloud": "china"})),
            &budget,
        )
        .await;
        assert_eq!(
            elsewhere.err().map(|error| error.message).as_deref(),
            Some("Cloud must be \"public\" or \"usgov\"; received \"china\".")
        );
        assert_eq!(
            arm.subscriptions(&settings_auto)
                .await
                .map_err(|e| e.message)?,
            vec![sub1.to_string()]
        );
        assert_eq!(
            arm.subscriptions(&settings_named)
                .await
                .map_err(|e| e.message)?,
            vec![sub2.to_string()]
        );
        assert!(arm
            .list_activity_log("bad-guid", "2026-01-01", "2026-01-02")
            .await
            .is_err());
        let (evs, done) = arm
            .list_activity_log(sub1, "2026-01-01", "2026-01-02")
            .await
            .map_err(|e| e.message)?;
        assert_eq!(evs.len(), 2);
        assert!(done);

        let zero_budget = ReadBudget::new(0, std::time::Duration::from_secs(60));
        let arm_spent = Arm::signed_in(&clouds, &settings_auto, &zero_budget)
            .await
            .map_err(|e| e.message)?;
        let err = arm_spent
            .subscriptions(&settings_auto)
            .await
            .err()
            .ok_or("expected budget err")?;
        assert!(is_budget_spent(&err));

        server.abort();
        Ok(())
    }
}
