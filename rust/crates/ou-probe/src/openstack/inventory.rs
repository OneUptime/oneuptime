//! Reduced OpenStack inventory records, parsers, incremental Nova server reader,
//! and Nova instance action log builder (`OpenStackInventory.ts`,
//! `OpenStackInstanceReader.ts`, `OpenStackInstanceActions.ts` at `9d77202ce4e`).

use crate::openstack::client::{
    encode_uri_component, OpenStackGetOptions, OpenStackListAnswer, OpenStackListOptions,
    OpenStackPaging, OpenStackQuery, OpenStackQueryValue, OpenStackServiceClient,
    OPENSTACK_INSTANCE_ACTION_READS_LEFT_FOR_LATER, OPENSTACK_INSTANCE_ACTION_READS_PER_COLLECTION,
};
use crate::openstack::keystone::{
    OpenStackCollectorMemory, OpenStackInstanceState, INSTANCE_STATE_IDLE_TIMEOUT_IN_MS,
};
use crate::openstack::transport::{OpenStackApiErrorKind, OpenStackTransportError};
use crate::openstack::types::{
    get_openstack_flavor_request, json_to_f64, json_to_non_empty_text, json_to_strings,
    json_to_text, parse_openstack_utc_ms, OpenStackFlavorRequest, OpenStackInstanceReadMode,
    OpenStackPlacementAnswer, OPENSTACK_PROBE_ACTION_MESSAGE_PREFIX,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

fn empty_map() -> Map<String, Value> {
    Map::new()
}

fn obj_ref(val: Option<&Value>) -> Option<&Map<String, Value>> {
    val.and_then(Value::as_object)
}

// =========================================================================
// Keystone
// =========================================================================

#[derive(Debug, Clone)]
pub struct KeystoneDomainRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub enabled: bool,
}

pub fn to_keystone_domain(item: &Value) -> KeystoneDomainRecord {
    KeystoneDomainRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        description: json_to_text(item.get("description")),
        enabled: item.get("enabled").and_then(Value::as_bool) == Some(true),
    }
}

#[derive(Debug, Clone)]
pub struct KeystoneProjectRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub description: Option<String>,
    pub domain_id: Option<String>,
    pub parent_id: Option<String>,
    pub enabled: bool,
    pub is_domain: bool,
    pub tags: Vec<String>,
}

pub fn to_keystone_project(item: &Value) -> KeystoneProjectRecord {
    KeystoneProjectRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        description: json_to_text(item.get("description")),
        domain_id: json_to_text(item.get("domain_id")),
        parent_id: json_to_text(item.get("parent_id")),
        enabled: item.get("enabled").and_then(Value::as_bool) == Some(true),
        is_domain: item.get("is_domain").and_then(Value::as_bool) == Some(true),
        tags: json_to_strings(item.get("tags")),
    }
}

// =========================================================================
// Nova
// =========================================================================

#[derive(Debug, Clone)]
pub struct NovaServiceRecord {
    pub id: Option<String>,
    pub binary: Option<String>,
    pub host: Option<String>,
    pub zone: Option<String>,
    pub status: Option<String>,
    pub state: Option<String>,
    pub disabled_reason: Option<String>,
    pub forced_down: Option<bool>,
}

pub fn to_nova_service(item: &Value) -> NovaServiceRecord {
    NovaServiceRecord {
        id: json_to_text(item.get("id")),
        binary: json_to_text(item.get("binary")),
        host: json_to_text(item.get("host")),
        zone: json_to_text(item.get("zone")),
        status: json_to_text(item.get("status")),
        state: json_to_text(item.get("state")),
        disabled_reason: json_to_text(item.get("disabled_reason")),
        forced_down: item.get("forced_down").and_then(Value::as_bool),
    }
}

#[derive(Debug, Clone)]
pub struct NovaHypervisorRecord {
    pub hostname: Option<String>,
    pub service_host: Option<String>,
    pub running_vms: Option<f64>,
    pub current_workload: Option<f64>,
    pub vcpus: Option<f64>,
    pub vcpus_used: Option<f64>,
    pub memory_mb: Option<f64>,
    pub memory_mb_used: Option<f64>,
    pub local_gb: Option<f64>,
    pub local_gb_used: Option<f64>,
    pub free_disk_gb: Option<f64>,
}

fn read_vcpus(item: &Value) -> Option<f64> {
    let parsed_cpu_info: Option<Value> = match item.get("cpu_info") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(other) => Some(other.clone()),
        None => None,
    };
    if let Some(info) = parsed_cpu_info.as_ref().and_then(Value::as_object) {
        if !info.is_empty() {
            let topology = obj_ref(info.get("topology"));
            let cells = topology
                .and_then(|t| json_to_f64(t.get("cells")))
                .unwrap_or(0.0)
                .max(1.0);
            let sockets = topology
                .and_then(|t| json_to_f64(t.get("sockets")))
                .unwrap_or(0.0);
            let cores = topology
                .and_then(|t| json_to_f64(t.get("cores")))
                .unwrap_or(0.0);
            let threads = topology
                .and_then(|t| json_to_f64(t.get("threads")))
                .unwrap_or(0.0);
            return Some(cells * sockets * cores * threads);
        }
    }
    json_to_f64(item.get("vcpus"))
}

pub fn to_nova_hypervisor(item: &Value) -> NovaHypervisorRecord {
    NovaHypervisorRecord {
        hostname: json_to_text(item.get("hypervisor_hostname")),
        service_host: obj_ref(item.get("service")).and_then(|s| json_to_text(s.get("host"))),
        running_vms: json_to_f64(item.get("running_vms")),
        current_workload: json_to_f64(item.get("current_workload")),
        vcpus: read_vcpus(item),
        vcpus_used: json_to_f64(item.get("vcpus_used")),
        memory_mb: json_to_f64(item.get("memory_mb")),
        memory_mb_used: json_to_f64(item.get("memory_mb_used")),
        local_gb: json_to_f64(item.get("local_gb")),
        local_gb_used: json_to_f64(item.get("local_gb_used")),
        free_disk_gb: json_to_f64(item.get("free_disk_gb")),
    }
}

#[derive(Debug, Clone)]
pub struct NovaAggregateRecord {
    pub name: Option<String>,
    pub availability_zone: Option<String>,
    pub hosts: Vec<String>,
    pub is_zone_only: bool,
}

pub fn to_nova_aggregate(item: &Value) -> NovaAggregateRecord {
    let meta = obj_ref(item.get("metadata"));
    let is_zone_only = meta.is_some_and(|m| m.len() == 1 && m.contains_key("availability_zone"));
    NovaAggregateRecord {
        name: json_to_text(item.get("name")),
        availability_zone: json_to_text(item.get("availability_zone")),
        hosts: json_to_strings(item.get("hosts")),
        is_zone_only,
    }
}

#[derive(Debug, Clone)]
pub struct NovaFlavorRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub vcpus: Option<f64>,
    pub ram: Option<f64>,
    pub disk: Option<f64>,
    pub is_public: bool,
    pub is_disabled: bool,
    pub request: OpenStackFlavorRequest,
}

pub fn to_nova_flavor(item: &Value) -> NovaFlavorRecord {
    let vcpus = json_to_f64(item.get("vcpus"));
    let ram = json_to_f64(item.get("ram"));
    let disk = json_to_f64(item.get("disk"));
    let empty = empty_map();
    let extra_specs = obj_ref(item.get("extra_specs")).unwrap_or(&empty);
    NovaFlavorRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        vcpus,
        ram,
        disk,
        is_public: item
            .get("os-flavor-access:is_public")
            .and_then(Value::as_bool)
            == Some(true),
        is_disabled: item
            .get("OS-FLV-DISABLED:disabled")
            .and_then(Value::as_bool)
            == Some(true),
        request: get_openstack_flavor_request(
            vcpus,
            ram,
            disk,
            json_to_f64(item.get("OS-FLV-EXT-DATA:ephemeral")),
            json_to_f64(item.get("swap")),
            extra_specs,
        ),
    }
}

#[derive(Debug, Clone)]
pub struct NovaServerRecord {
    pub id: String,
    pub name: Option<String>,
    pub status: Option<String>,
    pub tenant_id: Option<String>,
    pub user_id: Option<String>,
    pub address_ipv4: Option<String>,
    pub address_ipv6: Option<String>,
    pub network_names: Vec<String>,
    pub host_id: Option<String>,
    pub hypervisor_hostname: Option<String>,
    pub availability_zone: Option<String>,
    pub flavor_id: Option<String>,
    pub flavor_name: Option<String>,
    pub instance_name: Option<String>,
    pub image_id: Option<String>,
    pub task_state: Option<String>,
    pub updated_at: Option<String>,
    pub fault_message: Option<String>,
}

fn read_server_address(item: &Value, access_field: &str, version: i64) -> Option<String> {
    if let Some(access) = json_to_text(item.get(access_field)).filter(|s| !s.is_empty()) {
        return Some(access);
    }
    let networks = obj_ref(item.get("addresses"))?;
    let mut names: Vec<&String> = networks.keys().collect();
    names.sort();
    let mut fixed: Option<String> = None;
    for net in names {
        let Some(entries) = networks.get(net).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            let Some(addr) = json_to_text(entry.get("addr")).filter(|s| !s.is_empty()) else {
                continue;
            };
            if json_to_f64(entry.get("version")).map(|v| v as i64) != Some(version) {
                continue;
            }
            if entry.get("OS-EXT-IPS:type").and_then(Value::as_str) == Some("floating") {
                return Some(addr);
            }
            if fixed.is_none() {
                fixed = Some(addr);
            }
        }
    }
    fixed
}

pub fn to_nova_server(item: &Value) -> Option<NovaServerRecord> {
    let id = json_to_text(item.get("id")).filter(|s| !s.is_empty())?;
    let flavor = obj_ref(item.get("flavor"));
    let mut network_names: Vec<String> = obj_ref(item.get("addresses"))
        .map(|m| m.keys().cloned().collect())
        .unwrap_or_default();
    network_names.sort();
    Some(NovaServerRecord {
        id,
        name: json_to_text(item.get("name")),
        status: json_to_text(item.get("status")),
        tenant_id: json_to_text(item.get("tenant_id")),
        user_id: json_to_text(item.get("user_id")),
        address_ipv4: read_server_address(item, "accessIPv4", 4),
        address_ipv6: read_server_address(item, "accessIPv6", 6),
        network_names,
        host_id: json_to_text(item.get("hostId")),
        hypervisor_hostname: json_to_text(item.get("OS-EXT-SRV-ATTR:hypervisor_hostname")),
        availability_zone: json_to_text(item.get("OS-EXT-AZ:availability_zone")),
        flavor_id: flavor.and_then(|f| json_to_text(f.get("id"))),
        flavor_name: flavor.and_then(|f| json_to_text(f.get("original_name"))),
        instance_name: json_to_text(item.get("OS-EXT-SRV-ATTR:instance_name")),
        image_id: obj_ref(item.get("image")).and_then(|i| json_to_text(i.get("id"))),
        task_state: json_to_text(item.get("OS-EXT-STS:task_state")),
        updated_at: json_to_text(item.get("updated")),
        fault_message: obj_ref(item.get("fault")).and_then(|f| json_to_text(f.get("message"))),
    })
}

#[derive(Debug, Clone)]
pub struct NovaQuotaDetail {
    pub in_use: f64,
    pub reserved: f64,
    pub limit: f64,
}

#[derive(Debug, Clone)]
pub struct NovaQuotaRecord {
    pub project_id: String,
    pub project_name: Option<String>,
    pub quotas: BTreeMap<String, NovaQuotaDetail>,
}

#[derive(Debug, Clone)]
pub struct NovaLimitsRecord {
    pub project_id: String,
    pub project_name: Option<String>,
    pub max_total_cores: Option<f64>,
    pub total_cores_used: Option<f64>,
    pub max_total_ram_size: Option<f64>,
    pub total_ram_used: Option<f64>,
    pub max_total_instances: Option<f64>,
    pub total_instances_used: Option<f64>,
}

// =========================================================================
// Placement
// =========================================================================

#[derive(Debug, Clone)]
pub struct PlacementInventoryRecord {
    pub resource_class: String,
    pub total: Option<f64>,
    pub reserved: Option<f64>,
    pub allocation_ratio: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct PlacementAllocationRecord {
    pub consumer_id: String,
    pub resource_class: String,
    pub amount: f64,
}

#[derive(Debug, Clone)]
pub struct PlacementProviderRecord {
    pub uuid: String,
    pub name: Option<String>,
    pub generation: Option<f64>,
    pub inventories: Option<Vec<PlacementInventoryRecord>>,
    pub usages: Option<BTreeMap<String, f64>>,
    pub allocations: Option<Vec<PlacementAllocationRecord>>,
}

#[derive(Debug, Clone)]
pub struct PlacementFlavorAnswer {
    pub flavor_id: String,
    pub flavor_name: Option<String>,
    pub asked_at: String,
    pub answer: OpenStackPlacementAnswer,
}

// =========================================================================
// Neutron
// =========================================================================

#[derive(Debug, Clone)]
pub struct NeutronAgentRecord {
    pub id: Option<String>,
    pub binary: Option<String>,
    pub host: Option<String>,
    pub availability_zone: Option<String>,
    pub is_alive: bool,
    pub is_admin_up: bool,
}

pub fn to_neutron_agent(item: &Value) -> NeutronAgentRecord {
    NeutronAgentRecord {
        id: json_to_text(item.get("id")),
        binary: json_to_text(item.get("binary")),
        host: json_to_text(item.get("host")),
        availability_zone: json_to_text(item.get("availability_zone")),
        is_alive: item.get("alive").and_then(Value::as_bool) == Some(true),
        is_admin_up: item.get("admin_state_up").and_then(Value::as_bool) == Some(true),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronNetworkRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub tenant_id: Option<String>,
    pub status: Option<String>,
    pub is_shared: bool,
    pub is_external: bool,
    pub network_type: Option<String>,
    pub physical_network: Option<String>,
    pub segmentation_id: Option<String>,
    pub subnets: Vec<String>,
    pub tags: Vec<String>,
    pub mtu: f64,
}

pub fn to_neutron_network(item: &Value) -> NeutronNetworkRecord {
    NeutronNetworkRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        tenant_id: json_to_text(item.get("tenant_id"))
            .or_else(|| json_to_text(item.get("project_id"))),
        status: json_to_text(item.get("status")),
        is_shared: item.get("shared").and_then(Value::as_bool) == Some(true),
        is_external: item.get("router:external").and_then(Value::as_bool) == Some(true),
        network_type: json_to_text(item.get("provider:network_type")),
        physical_network: json_to_text(item.get("provider:physical_network")),
        segmentation_id: json_to_text(item.get("provider:segmentation_id")),
        subnets: json_to_strings(item.get("subnets")),
        tags: json_to_strings(item.get("tags")),
        mtu: json_to_f64(item.get("mtu")).unwrap_or(0.0),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronSubnetRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub tenant_id: Option<String>,
    pub network_id: Option<String>,
    pub cidr: Option<String>,
    pub gateway_ip: Option<String>,
    pub enable_dhcp: bool,
    pub dns_nameservers: Vec<String>,
    pub tags: Vec<String>,
}

pub fn to_neutron_subnet(item: &Value) -> NeutronSubnetRecord {
    NeutronSubnetRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        tenant_id: json_to_text(item.get("tenant_id"))
            .or_else(|| json_to_text(item.get("project_id"))),
        network_id: json_to_text(item.get("network_id")),
        cidr: json_to_text(item.get("cidr")),
        gateway_ip: json_to_text(item.get("gateway_ip")),
        enable_dhcp: item.get("enable_dhcp").and_then(Value::as_bool) == Some(true),
        dns_nameservers: json_to_strings(item.get("dns_nameservers")),
        tags: json_to_strings(item.get("tags")),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronRouterRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub is_admin_up: bool,
    pub external_network_id: Option<String>,
}

pub fn to_neutron_router(item: &Value) -> NeutronRouterRecord {
    NeutronRouterRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id"))
            .or_else(|| json_to_text(item.get("tenant_id"))),
        status: json_to_text(item.get("status")),
        is_admin_up: item.get("admin_state_up").and_then(Value::as_bool) == Some(true),
        external_network_id: obj_ref(item.get("external_gateway_info"))
            .and_then(|g| json_to_text(g.get("network_id"))),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronL3AgentRecord {
    pub router_id: String,
    pub agent_id: Option<String>,
    pub host: Option<String>,
    pub ha_state: Option<String>,
    pub is_alive: bool,
    pub is_admin_up: bool,
}

#[derive(Debug, Clone)]
pub struct NeutronDhcpAgentNetworksRecord {
    pub agent_id: String,
    pub network_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct NeutronFloatingIpRecord {
    pub id: Option<String>,
    pub address: Option<String>,
    pub network_id: Option<String>,
    pub router_id: Option<String>,
    pub port_id: Option<String>,
    pub fixed_ip: Option<String>,
    pub status: Option<String>,
    pub project_id: Option<String>,
}

pub fn to_neutron_floating_ip(item: &Value) -> NeutronFloatingIpRecord {
    NeutronFloatingIpRecord {
        id: json_to_text(item.get("id")),
        address: json_to_text(item.get("floating_ip_address")),
        network_id: json_to_text(item.get("floating_network_id")),
        router_id: json_to_text(item.get("router_id")),
        port_id: json_to_text(item.get("port_id")),
        fixed_ip: json_to_text(item.get("fixed_ip_address")),
        status: json_to_text(item.get("status")),
        project_id: json_to_text(item.get("project_id"))
            .or_else(|| json_to_text(item.get("tenant_id"))),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronSubnetAvailabilityRecord {
    pub network_id: Option<String>,
    pub network_name: Option<String>,
    pub project_id: Option<String>,
    pub ip_version: Option<f64>,
    pub cidr: Option<String>,
    pub subnet_name: Option<String>,
    pub total_ips: Option<f64>,
    pub used_ips: Option<f64>,
}

pub fn to_neutron_subnet_availabilities(item: &Value) -> Vec<NeutronSubnetAvailabilityRecord> {
    let Some(subnets) = item.get("subnet_ip_availability").and_then(Value::as_array) else {
        return Vec::new();
    };
    let network_id = json_to_text(item.get("network_id"));
    let network_name = json_to_text(item.get("network_name"));
    let project_id = json_to_non_empty_text(item.get("project_id"))
        .or_else(|| json_to_text(item.get("tenant_id")));
    subnets
        .iter()
        .map(|s| NeutronSubnetAvailabilityRecord {
            network_id: network_id.clone(),
            network_name: network_name.clone(),
            project_id: project_id.clone(),
            ip_version: json_to_f64(s.get("ip_version")),
            cidr: json_to_text(s.get("cidr")),
            subnet_name: json_to_text(s.get("subnet_name")),
            total_ips: json_to_f64(s.get("total_ips")),
            used_ips: json_to_f64(s.get("used_ips")),
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct NeutronPortRecord {
    pub id: Option<String>,
    pub network_id: Option<String>,
    pub mac_address: Option<String>,
    pub device_owner: Option<String>,
    pub device_id: Option<String>,
    pub status: Option<String>,
    pub vif_type: Option<String>,
    pub is_admin_up: bool,
    pub fixed_ips: Vec<String>,
}

pub fn to_neutron_port(item: &Value) -> NeutronPortRecord {
    let fixed_ips = item
        .get("fixed_ips")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|f| json_to_non_empty_text(f.get("ip_address")))
                .collect()
        })
        .unwrap_or_default();
    NeutronPortRecord {
        id: json_to_text(item.get("id")),
        network_id: json_to_text(item.get("network_id")),
        mac_address: json_to_text(item.get("mac_address")),
        device_owner: json_to_text(item.get("device_owner")),
        device_id: json_to_text(item.get("device_id")),
        status: json_to_text(item.get("status")),
        vif_type: json_to_text(item.get("binding:vif_type")),
        is_admin_up: item.get("admin_state_up").and_then(Value::as_bool) == Some(true),
        fixed_ips,
    }
}

#[derive(Debug, Clone)]
pub struct NeutronVpnServiceRecord {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub subnet_id: Option<String>,
    pub router_id: Option<String>,
    pub is_admin_up: bool,
    pub name: Option<String>,
    pub external_ipv4: Option<String>,
    pub external_ipv6: Option<String>,
    pub flavor_id: Option<String>,
    pub status: Option<String>,
}

pub fn to_neutron_vpn_service(item: &Value) -> NeutronVpnServiceRecord {
    NeutronVpnServiceRecord {
        id: json_to_text(item.get("id")),
        project_id: json_to_text(item.get("project_id"))
            .or_else(|| json_to_text(item.get("tenant_id"))),
        subnet_id: json_to_text(item.get("subnet_id")),
        router_id: json_to_text(item.get("router_id")),
        is_admin_up: item.get("admin_state_up").and_then(Value::as_bool) == Some(true),
        name: json_to_text(item.get("name")),
        external_ipv4: json_to_text(item.get("external_v4_ip")),
        external_ipv6: json_to_text(item.get("external_v6_ip")),
        flavor_id: json_to_text(item.get("flavor_id")),
        status: json_to_text(item.get("status")),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronVpnConnectionRecord {
    pub id: Option<String>,
    pub project_id: Option<String>,
    pub is_admin_up: bool,
    pub name: Option<String>,
    pub vpn_service_id: Option<String>,
    pub ike_policy_id: Option<String>,
    pub ipsec_policy_id: Option<String>,
    pub peer_id: Option<String>,
    pub peer_endpoint_group_id: Option<String>,
    pub local_id: Option<String>,
    pub local_endpoint_group_id: Option<String>,
    pub status: Option<String>,
}

pub fn to_neutron_vpn_connection(item: &Value) -> NeutronVpnConnectionRecord {
    NeutronVpnConnectionRecord {
        id: json_to_text(item.get("id")),
        project_id: json_to_text(item.get("project_id"))
            .or_else(|| json_to_text(item.get("tenant_id"))),
        is_admin_up: item.get("admin_state_up").and_then(Value::as_bool) == Some(true),
        name: json_to_text(item.get("name")),
        vpn_service_id: json_to_text(item.get("vpnservice_id")),
        ike_policy_id: json_to_text(item.get("ikepolicy_id")),
        ipsec_policy_id: json_to_text(item.get("ipsecpolicy_id")),
        peer_id: json_to_text(item.get("peer_id")),
        peer_endpoint_group_id: json_to_text(item.get("peer_ep_group_id")),
        local_id: json_to_text(item.get("local_id")),
        local_endpoint_group_id: json_to_text(item.get("local_ep_group_id")),
        status: json_to_text(item.get("status")),
    }
}

#[derive(Debug, Clone)]
pub struct NeutronQuotaDetail {
    pub used: f64,
    pub reserved: f64,
    pub limit: f64,
}

#[derive(Debug, Clone)]
pub struct NeutronQuotaRecord {
    pub project_id: String,
    pub project_name: Option<String>,
    pub quotas: BTreeMap<String, NeutronQuotaDetail>,
}

// =========================================================================
// Cinder
// =========================================================================

#[derive(Debug, Clone)]
pub struct CinderServiceRecord {
    pub binary: Option<String>,
    pub host: Option<String>,
    pub zone: Option<String>,
    pub status: Option<String>,
    pub state: Option<String>,
    pub disabled_reason: Option<String>,
}

pub fn to_cinder_service(item: &Value) -> CinderServiceRecord {
    CinderServiceRecord {
        binary: json_to_text(item.get("binary")),
        host: json_to_text(item.get("host")),
        zone: json_to_text(item.get("zone")),
        status: json_to_text(item.get("status")),
        state: json_to_text(item.get("state")),
        disabled_reason: json_to_text(item.get("disabled_reason")),
    }
}

#[derive(Debug, Clone)]
pub struct CinderPoolRecord {
    pub name: Option<String>,
    pub backend_name: Option<String>,
    pub vendor_name: Option<String>,
    pub storage_protocol: Option<String>,
    pub location_info: Option<String>,
    pub free_capacity_gb: Option<f64>,
    pub total_capacity_gb: Option<f64>,
}

pub fn to_cinder_pool(item: &Value) -> CinderPoolRecord {
    let caps = obj_ref(item.get("capabilities"));
    CinderPoolRecord {
        name: json_to_text(item.get("name")),
        backend_name: caps.and_then(|c| json_to_text(c.get("volume_backend_name"))),
        vendor_name: caps.and_then(|c| json_to_text(c.get("vendor_name"))),
        storage_protocol: caps.and_then(|c| json_to_text(c.get("storage_protocol"))),
        location_info: caps.and_then(|c| json_to_text(c.get("location_info"))),
        free_capacity_gb: caps.and_then(|c| json_to_f64(c.get("free_capacity_gb"))),
        total_capacity_gb: caps.and_then(|c| json_to_f64(c.get("total_capacity_gb"))),
    }
}

#[derive(Debug, Clone)]
pub struct CinderVolumeRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub availability_zone: Option<String>,
    pub bootable: Option<String>,
    pub tenant_id: Option<String>,
    pub user_id: Option<String>,
    pub volume_type: Option<String>,
    pub server_id: Option<String>,
    pub pool_name: Option<String>,
    pub image_id: Option<String>,
    pub size_gb: Option<f64>,
    pub updated_at: Option<String>,
}

pub fn to_cinder_volume(item: &Value) -> CinderVolumeRecord {
    let server_id = item
        .get("attachments")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(|att| json_to_text(att.get("server_id")));
    CinderVolumeRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        status: json_to_text(item.get("status")),
        availability_zone: json_to_text(item.get("availability_zone")),
        bootable: json_to_text(item.get("bootable")),
        tenant_id: json_to_text(item.get("os-vol-tenant-attr:tenant_id")),
        user_id: json_to_text(item.get("user_id")),
        volume_type: json_to_text(item.get("volume_type")),
        server_id,
        pool_name: json_to_text(item.get("os-vol-host-attr:host")),
        image_id: obj_ref(item.get("volume_image_metadata"))
            .and_then(|m| json_to_text(m.get("image_id"))),
        size_gb: json_to_f64(item.get("size")),
        updated_at: json_to_text(item.get("updated_at")),
    }
}

#[derive(Debug, Clone)]
pub struct CinderSnapshotRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub tenant_id: Option<String>,
    pub volume_id: Option<String>,
    pub size_gb: Option<f64>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

pub fn to_cinder_snapshot(item: &Value) -> CinderSnapshotRecord {
    CinderSnapshotRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        status: json_to_text(item.get("status")),
        tenant_id: json_to_text(item.get("os-extended-snapshot-attributes:project_id")),
        volume_id: json_to_text(item.get("volume_id")),
        size_gb: json_to_f64(item.get("size")),
        created_at: json_to_text(item.get("created_at")),
        updated_at: json_to_text(item.get("updated_at")),
    }
}

#[derive(Debug, Clone)]
pub struct CinderBackupRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub tenant_id: Option<String>,
    pub volume_id: Option<String>,
    pub availability_zone: Option<String>,
    pub is_incremental: bool,
    pub size_gb: Option<f64>,
    pub updated_at: Option<String>,
}

pub fn to_cinder_backup(item: &Value) -> CinderBackupRecord {
    CinderBackupRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        status: json_to_text(item.get("status")),
        tenant_id: json_to_text(item.get("os-backup-project-attr:project_id")),
        volume_id: json_to_text(item.get("volume_id")),
        availability_zone: json_to_text(item.get("availability_zone")),
        is_incremental: item.get("is_incremental").and_then(Value::as_bool) == Some(true),
        size_gb: json_to_f64(item.get("size")),
        updated_at: json_to_text(item.get("updated_at")),
    }
}

#[derive(Debug, Clone)]
pub struct CinderLimitsRecord {
    pub project_id: String,
    pub project_name: Option<String>,
    pub volume_max_gb: Option<f64>,
    pub volume_used_gb: Option<f64>,
    pub backup_max_gb: Option<f64>,
    pub backup_used_gb: Option<f64>,
    pub type_quota_gb: BTreeMap<String, f64>,
}

// =========================================================================
// Glance
// =========================================================================

#[derive(Debug, Clone)]
pub struct GlanceImageRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub owner: Option<String>,
    pub size_bytes: f64,
    pub status: Option<String>,
    pub visibility: Option<String>,
    pub is_hidden: bool,
    pub is_protected: bool,
    pub image_type: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
}

pub fn to_glance_image(item: &Value) -> GlanceImageRecord {
    GlanceImageRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        owner: json_to_text(item.get("owner")),
        size_bytes: json_to_f64(item.get("size")).unwrap_or(0.0),
        status: json_to_text(item.get("status")),
        visibility: json_to_text(item.get("visibility")),
        is_hidden: item.get("os_hidden").and_then(Value::as_bool) == Some(true),
        is_protected: item.get("protected").and_then(Value::as_bool) == Some(true),
        image_type: json_to_text(item.get("image_type")),
        created_at: json_to_text(item.get("created_at")),
        updated_at: json_to_text(item.get("updated_at")),
    }
}

// =========================================================================
// Optional services (Ironic, Heat, Magnum, Manila, Octavia, Trove, Gnocchi, Designate, Swift, Barbican, CloudKitty)
// =========================================================================

#[derive(Debug, Clone)]
pub struct IronicNodeRecord {
    pub uuid: Option<String>,
    pub name: Option<String>,
    pub provision_state: Option<String>,
    pub power_state: Option<String>,
    pub target_provision_state: Option<String>,
    pub target_power_state: Option<String>,
    pub is_in_maintenance: bool,
    pub maintenance_reason: Option<String>,
    pub fault: Option<String>,
    pub last_error: Option<String>,
    pub resource_class: Option<String>,
    pub driver: Option<String>,
    pub instance_uuid: Option<String>,
    pub owner: Option<String>,
    pub lessee: Option<String>,
    pub conductor: Option<String>,
    pub conductor_group: Option<String>,
    pub is_retired: bool,
    pub retired_reason: Option<String>,
    pub is_console_enabled: bool,
    pub provision_updated_at: Option<String>,
    pub updated_at: Option<String>,
}

pub fn to_ironic_node(item: &Value) -> IronicNodeRecord {
    IronicNodeRecord {
        uuid: json_to_text(item.get("uuid")),
        name: json_to_text(item.get("name")),
        provision_state: json_to_text(item.get("provision_state")),
        power_state: json_to_text(item.get("power_state")),
        target_provision_state: json_to_text(item.get("target_provision_state")),
        target_power_state: json_to_text(item.get("target_power_state")),
        is_in_maintenance: item.get("maintenance").and_then(Value::as_bool) == Some(true),
        maintenance_reason: json_to_text(item.get("maintenance_reason")),
        fault: json_to_text(item.get("fault")),
        last_error: json_to_text(item.get("last_error")),
        resource_class: json_to_text(item.get("resource_class")),
        driver: json_to_text(item.get("driver")),
        instance_uuid: json_to_text(item.get("instance_uuid")),
        owner: json_to_text(item.get("owner")),
        lessee: json_to_text(item.get("lessee")),
        conductor: json_to_text(item.get("conductor")),
        conductor_group: json_to_text(item.get("conductor_group")),
        is_retired: item.get("retired").and_then(Value::as_bool) == Some(true),
        retired_reason: json_to_text(item.get("retired_reason")),
        is_console_enabled: item.get("console_enabled").and_then(Value::as_bool) == Some(true),
        provision_updated_at: json_to_text(item.get("provision_updated_at")),
        updated_at: json_to_text(item.get("updated_at")),
    }
}

#[derive(Debug, Clone)]
pub struct IronicConductorRecord {
    pub hostname: Option<String>,
    pub conductor_group: Option<String>,
    pub is_alive: bool,
}

pub fn to_ironic_conductor(item: &Value) -> IronicConductorRecord {
    IronicConductorRecord {
        hostname: json_to_text(item.get("hostname")),
        conductor_group: json_to_text(item.get("conductor_group")),
        is_alive: item.get("alive").and_then(Value::as_bool) == Some(true),
    }
}

#[derive(Debug, Clone)]
pub struct HeatStackResources {
    pub status: Option<String>,
    pub instance_ids: Vec<String>,
    pub volume_ids: Vec<String>,
}

pub fn to_heat_stack_resources(status: Option<String>, resources: &[Value]) -> HeatStackResources {
    let ids_of = |rtype: &str| -> Vec<String> {
        let mut set = BTreeSet::new();
        for res in resources {
            if res.get("resource_type").and_then(Value::as_str) == Some(rtype) {
                if let Some(id) = json_to_non_empty_text(res.get("physical_resource_id")) {
                    set.insert(id);
                }
            }
        }
        set.into_iter().collect()
    };
    HeatStackResources {
        status,
        instance_ids: ids_of("OS::Nova::Server"),
        volume_ids: ids_of("OS::Cinder::Volume"),
    }
}

#[derive(Debug, Clone)]
pub struct HeatStackRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub status_reason: Option<String>,
    pub parent_id: Option<String>,
    pub resources: Option<HeatStackResources>,
}

pub fn to_heat_stack(item: &Value) -> HeatStackRecord {
    HeatStackRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("stack_name")),
        project_id: json_to_text(item.get("project")),
        status: json_to_text(item.get("stack_status")),
        status_reason: json_to_text(item.get("stack_status_reason")),
        parent_id: json_to_text(item.get("parent")),
        resources: None,
    }
}

#[derive(Debug, Clone)]
pub struct HeatEngineRecord {
    pub id: Option<String>,
    pub host: Option<String>,
    pub binary: Option<String>,
    pub is_up: bool,
}

pub fn to_heat_engine(item: &Value) -> HeatEngineRecord {
    HeatEngineRecord {
        id: json_to_non_empty_text(item.get("engine_id")).or_else(|| json_to_text(item.get("id"))),
        host: json_to_non_empty_text(item.get("hostname"))
            .or_else(|| json_to_text(item.get("host"))),
        binary: json_to_text(item.get("binary")),
        is_up: json_to_text(item.get("status")).as_deref() == Some("up"),
    }
}

#[derive(Debug, Clone)]
pub struct MagnumClusterDetails {
    pub status: Option<String>,
    pub project_id: Option<String>,
    pub status_reason: Option<String>,
    pub coe_version: Option<String>,
    pub api_address: Option<String>,
}

pub fn to_magnum_cluster_details(body: &Map<String, Value>) -> MagnumClusterDetails {
    MagnumClusterDetails {
        status: json_to_text(body.get("status")),
        project_id: json_to_text(body.get("project_id")),
        status_reason: json_to_text(body.get("status_reason")),
        coe_version: json_to_text(body.get("coe_version")),
        api_address: json_to_text(body.get("api_address")),
    }
}

#[derive(Debug, Clone)]
pub struct MagnumClusterRecord {
    pub uuid: Option<String>,
    pub name: Option<String>,
    pub stack_id: Option<String>,
    pub status: Option<String>,
    pub health_status: Option<String>,
    pub node_count: Option<f64>,
    pub master_count: Option<f64>,
    pub cluster_template_id: Option<String>,
    pub cluster_template_name: Option<String>,
    pub project_id: Option<String>,
    pub status_reason: Option<String>,
    pub coe_version: Option<String>,
    pub api_address: Option<String>,
}

pub fn to_magnum_cluster(item: &Value) -> MagnumClusterRecord {
    MagnumClusterRecord {
        uuid: json_to_text(item.get("uuid")),
        name: json_to_text(item.get("name")),
        stack_id: json_to_text(item.get("stack_id")),
        status: json_to_text(item.get("status")),
        health_status: json_to_text(item.get("health_status")),
        node_count: json_to_f64(item.get("node_count")),
        master_count: json_to_f64(item.get("master_count")),
        cluster_template_id: json_to_text(item.get("cluster_template_id")),
        cluster_template_name: None,
        project_id: None,
        status_reason: None,
        coe_version: None,
        api_address: None,
    }
}

#[derive(Debug, Clone)]
pub struct MagnumConductorRecord {
    pub host: Option<String>,
    pub binary: Option<String>,
    pub is_up: bool,
    pub is_disabled: bool,
    pub disabled_reason: Option<String>,
}

pub fn to_magnum_conductor(item: &Value) -> MagnumConductorRecord {
    MagnumConductorRecord {
        host: json_to_text(item.get("host")),
        binary: json_to_text(item.get("binary")),
        is_up: json_to_text(item.get("state")).as_deref() == Some("up"),
        is_disabled: item.get("disabled").and_then(Value::as_bool) == Some(true),
        disabled_reason: json_to_text(item.get("disabled_reason")),
    }
}

#[derive(Debug, Clone)]
pub struct ManilaShareRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub size_gb: Option<f64>,
    pub availability_zone: Option<String>,
    pub protocol: Option<String>,
    pub share_type_name: Option<String>,
    pub access_rules_status: Option<String>,
    pub host: Option<String>,
}

pub fn to_manila_share(item: &Value) -> ManilaShareRecord {
    ManilaShareRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id")),
        status: json_to_text(item.get("status")),
        size_gb: json_to_f64(item.get("size")),
        availability_zone: json_to_text(item.get("availability_zone")),
        protocol: json_to_text(item.get("share_proto")),
        share_type_name: json_to_text(item.get("share_type_name")),
        access_rules_status: json_to_text(item.get("access_rules_status")),
        host: json_to_text(item.get("host")),
    }
}

#[derive(Debug, Clone)]
pub struct ManilaServiceRecord {
    pub host: Option<String>,
    pub binary: Option<String>,
    pub zone: Option<String>,
    pub state: Option<String>,
    pub is_disabled: bool,
}

pub fn to_manila_service(item: &Value) -> ManilaServiceRecord {
    ManilaServiceRecord {
        host: json_to_text(item.get("host")),
        binary: json_to_text(item.get("binary")),
        zone: json_to_text(item.get("zone")),
        state: json_to_text(item.get("state")),
        is_disabled: json_to_text(item.get("status")).as_deref() == Some("disabled"),
    }
}

#[derive(Debug, Clone)]
pub struct TroveInstanceRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub region_name: Option<String>,
    pub datastore_type: Option<String>,
    pub datastore_version: Option<String>,
    pub health_status: Option<String>,
    pub volume_size_gb: Option<f64>,
    pub volume_used_gb: Option<f64>,
    pub fault_message: Option<String>,
    pub task_description: Option<String>,
}

pub fn to_trove_instance(item: &Value) -> TroveInstanceRecord {
    let datastore = obj_ref(item.get("datastore"));
    let volume = obj_ref(item.get("volume"));
    let fault = obj_ref(item.get("fault"));
    TroveInstanceRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("tenant_id")),
        status: json_to_text(item.get("status")),
        region_name: json_to_text(item.get("region")),
        datastore_type: datastore.and_then(|d| json_to_text(d.get("type"))),
        datastore_version: datastore.and_then(|d| json_to_text(d.get("version"))),
        health_status: json_to_text(item.get("operating_status")),
        volume_size_gb: volume.and_then(|v| json_to_f64(v.get("size"))),
        volume_used_gb: volume.and_then(|v| json_to_f64(v.get("used"))),
        fault_message: fault.and_then(|f| json_to_text(f.get("message"))),
        task_description: json_to_text(item.get("task_description")),
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaLoadBalancerRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub provisioning_status: Option<String>,
    pub operating_status: Option<String>,
    pub provider: Option<String>,
    pub vip_address: Option<String>,
}

pub fn to_octavia_load_balancer(item: &Value) -> OctaviaLoadBalancerRecord {
    OctaviaLoadBalancerRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id")),
        provisioning_status: json_to_text(item.get("provisioning_status")),
        operating_status: json_to_text(item.get("operating_status")),
        provider: json_to_text(item.get("provider")),
        vip_address: json_to_text(item.get("vip_address")),
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaPoolRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub provisioning_status: Option<String>,
    pub operating_status: Option<String>,
    pub protocol: Option<String>,
    pub algorithm: Option<String>,
    pub load_balancer_ids: Option<String>,
}

pub fn to_octavia_pool(item: &Value) -> OctaviaPoolRecord {
    let lbs = item
        .get("loadbalancers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| json_to_non_empty_text(v.get("id")))
                .collect::<Vec<_>>()
                .join(",")
        })
        .filter(|s| !s.is_empty());
    OctaviaPoolRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id")),
        provisioning_status: json_to_text(item.get("provisioning_status")),
        operating_status: json_to_text(item.get("operating_status")),
        protocol: json_to_text(item.get("protocol")),
        algorithm: json_to_text(item.get("lb_algorithm")),
        load_balancer_ids: lbs,
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaAmphoraRecord {
    pub id: Option<String>,
    pub load_balancer_id: Option<String>,
    pub compute_id: Option<String>,
    pub role: Option<String>,
    pub status: Option<String>,
    pub cert_expiration: Option<String>,
    pub ha_ip: Option<String>,
    pub management_ip: Option<String>,
}

fn ends_with_timezone(s: &str) -> bool {
    if s.ends_with('Z') {
        return true;
    }
    let bytes = s.as_bytes();
    if bytes.len() >= 6 {
        let tail6 = &bytes[bytes.len() - 6..];
        if matches!(tail6[0], b'+' | b'-')
            && tail6[1].is_ascii_digit()
            && tail6[2].is_ascii_digit()
            && tail6[3] == b':'
            && tail6[4].is_ascii_digit()
            && tail6[5].is_ascii_digit()
        {
            return true;
        }
    }
    if bytes.len() >= 5 {
        let tail5 = &bytes[bytes.len() - 5..];
        if matches!(tail5[0], b'+' | b'-') && tail5[1..].iter().all(u8::is_ascii_digit) {
            return true;
        }
    }
    false
}

pub fn to_octavia_amphora(item: &Value) -> OctaviaAmphoraRecord {
    let expiration = json_to_text(item.get("cert_expiration")).map(|exp| {
        if !exp.is_empty() && !ends_with_timezone(&exp) {
            format!("{exp}Z")
        } else {
            exp
        }
    });
    OctaviaAmphoraRecord {
        id: json_to_text(item.get("id")),
        load_balancer_id: json_to_text(item.get("loadbalancer_id")),
        compute_id: json_to_text(item.get("compute_id")),
        role: json_to_text(item.get("role")),
        status: json_to_text(item.get("status")),
        cert_expiration: expiration,
        ha_ip: json_to_text(item.get("ha_ip")),
        management_ip: json_to_text(item.get("lb_network_ip")),
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaListenerRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub provisioning_status: Option<String>,
    pub operating_status: Option<String>,
    pub protocol: Option<String>,
    pub protocol_port: Option<f64>,
    pub load_balancer_id: Option<String>,
    pub default_pool_id: Option<String>,
}

pub fn to_octavia_listener(item: &Value) -> OctaviaListenerRecord {
    let load_balancer_id = item
        .get("loadbalancers")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(|v| json_to_text(v.get("id")));
    OctaviaListenerRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id")),
        provisioning_status: json_to_text(item.get("provisioning_status")),
        operating_status: json_to_text(item.get("operating_status")),
        protocol: json_to_text(item.get("protocol")),
        protocol_port: json_to_f64(item.get("protocol_port")),
        load_balancer_id,
        default_pool_id: json_to_text(item.get("default_pool_id")),
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaMemberRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub pool_id: String,
    pub project_id: Option<String>,
    pub provisioning_status: Option<String>,
    pub operating_status: Option<String>,
    pub address: Option<String>,
    pub protocol_port: Option<f64>,
    pub weight: Option<f64>,
    pub is_backup: bool,
}

pub fn to_octavia_member(item: &Value, pool_id: &str) -> OctaviaMemberRecord {
    OctaviaMemberRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        pool_id: pool_id.to_string(),
        project_id: json_to_text(item.get("project_id")),
        provisioning_status: json_to_text(item.get("provisioning_status")),
        operating_status: json_to_text(item.get("operating_status")),
        address: json_to_text(item.get("address")),
        protocol_port: json_to_f64(item.get("protocol_port")),
        weight: json_to_f64(item.get("weight")),
        is_backup: item.get("backup").and_then(Value::as_bool) == Some(true),
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaStats {
    pub active_connections: Option<f64>,
    pub total_connections: Option<f64>,
    pub bytes_in: Option<f64>,
    pub bytes_out: Option<f64>,
    pub request_errors: Option<f64>,
}

pub fn to_octavia_stats(body: &Map<String, Value>) -> OctaviaStats {
    let stats = obj_ref(body.get("stats"));
    OctaviaStats {
        active_connections: stats.and_then(|s| json_to_f64(s.get("active_connections"))),
        total_connections: stats.and_then(|s| json_to_f64(s.get("total_connections"))),
        bytes_in: stats.and_then(|s| json_to_f64(s.get("bytes_in"))),
        bytes_out: stats.and_then(|s| json_to_f64(s.get("bytes_out"))),
        request_errors: stats.and_then(|s| json_to_f64(s.get("request_errors"))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OctaviaRateScope {
    LoadBalancer,
    Listener,
}

impl OctaviaRateScope {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LoadBalancer => "loadbalancer",
            Self::Listener => "listener",
        }
    }
}

#[derive(Debug, Clone)]
pub struct OctaviaRates {
    pub scope: OctaviaRateScope,
    pub id: String,
    pub name: Option<String>,
    pub load_balancer_id: Option<String>,
    pub active_connections: Option<f64>,
    pub connections_per_second: Option<f64>,
    pub bytes_in_per_second: Option<f64>,
    pub bytes_out_per_second: Option<f64>,
    pub request_errors_per_second: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct GnocchiStatusRecord {
    pub measures_to_process: Option<f64>,
    pub metrics_with_measures: Option<f64>,
    pub processors: Option<usize>,
}

pub fn to_gnocchi_status(body: &Map<String, Value>) -> GnocchiStatusRecord {
    let summary = obj_ref(body.get("storage")).and_then(|s| obj_ref(s.get("summary")));
    let processors = obj_ref(body.get("metricd"))
        .and_then(|m| m.get("processors"))
        .and_then(Value::as_array)
        .map(Vec::len);
    GnocchiStatusRecord {
        measures_to_process: summary.and_then(|s| json_to_f64(s.get("measures"))),
        metrics_with_measures: summary.and_then(|s| json_to_f64(s.get("metrics"))),
        processors,
    }
}

#[derive(Debug, Clone)]
pub struct DesignateZoneRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub project_id: Option<String>,
    pub status: Option<String>,
    pub zone_type: Option<String>,
    pub action: Option<String>,
}

pub fn to_designate_zone(item: &Value) -> DesignateZoneRecord {
    DesignateZoneRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        project_id: json_to_text(item.get("project_id")),
        status: json_to_text(item.get("status")),
        zone_type: json_to_text(item.get("type")),
        action: json_to_text(item.get("action")),
    }
}

#[derive(Debug, Clone)]
pub struct DesignateRecordsetRecord {
    pub id: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
    pub record_type: Option<String>,
    pub zone_id: Option<String>,
    pub zone_name: Option<String>,
    pub project_id: Option<String>,
}

pub fn to_designate_recordset(item: &Value) -> DesignateRecordsetRecord {
    DesignateRecordsetRecord {
        id: json_to_text(item.get("id")),
        name: json_to_text(item.get("name")),
        status: json_to_text(item.get("status")),
        record_type: json_to_text(item.get("type")),
        zone_id: json_to_text(item.get("zone_id")),
        zone_name: json_to_text(item.get("zone_name")),
        project_id: json_to_text(item.get("project_id")),
    }
}

#[derive(Debug, Clone)]
pub struct DesignateServiceRecord {
    pub host: Option<String>,
    pub name: Option<String>,
    pub status: Option<String>,
}

pub fn to_designate_service_status(item: &Value) -> DesignateServiceRecord {
    DesignateServiceRecord {
        host: json_to_text(item.get("hostname")),
        name: json_to_text(item.get("service_name")),
        status: json_to_text(item.get("status")),
    }
}

#[derive(Debug, Clone)]
pub struct SwiftContainerRecord {
    pub name: Option<String>,
    pub bytes: Option<f64>,
    pub objects: Option<f64>,
    pub project_id: Option<String>,
}

pub fn to_swift_container(item: &Value, project_id: Option<String>) -> SwiftContainerRecord {
    SwiftContainerRecord {
        name: json_to_text(item.get("name")),
        bytes: json_to_f64(item.get("bytes")),
        objects: json_to_f64(item.get("count")),
        project_id,
    }
}

#[derive(Debug, Clone)]
pub struct SwiftReconReplication {
    pub ring: String,
    pub age_seconds: Option<f64>,
    pub failures: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct SwiftReconServerRecord {
    pub address: String,
    pub is_answering: bool,
    pub replication: Vec<SwiftReconReplication>,
    pub ring_checksums: BTreeMap<String, String>,
    pub unmounted_drives: Option<f64>,
}

pub fn to_swift_ring_name(file: &str) -> String {
    let name = match file.rfind('/') {
        Some(idx) => &file[idx + 1..],
        None => file,
    };
    name.strip_suffix(".ring.gz").unwrap_or(name).to_string()
}

pub fn to_swift_recon_replication(
    ring: &str,
    body: &Map<String, Value>,
    now_in_seconds: f64,
) -> SwiftReconReplication {
    let last = json_to_f64(body.get("replication_last"));
    let failures =
        obj_ref(body.get("replication_stats")).and_then(|s| json_to_f64(s.get("failure")));
    SwiftReconReplication {
        ring: ring.to_string(),
        age_seconds: last.map(|l| (now_in_seconds - l).round().max(0.0)),
        failures,
    }
}

#[derive(Debug, Clone)]
pub struct RatingRowRecord {
    pub project_id: String,
    pub period: String,
    pub rate: f64,
}

// =========================================================================
// Per-service inventory containers
// =========================================================================

#[derive(Debug, Clone, Default)]
pub struct OpenStackIdentityInventory {
    pub domains: Option<Vec<KeystoneDomainRecord>>,
    pub projects: Option<Vec<KeystoneProjectRecord>>,
    pub region_count: Option<usize>,
    pub user_count: Option<usize>,
    pub group_count: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackComputeInventory {
    pub microversion: Option<String>,
    pub services: Option<Vec<NovaServiceRecord>>,
    pub hypervisors: Option<Vec<NovaHypervisorRecord>>,
    pub aggregates: Option<Vec<NovaAggregateRecord>>,
    pub availability_zone_count: Option<usize>,
    pub flavors: Option<Vec<NovaFlavorRecord>>,
    pub servers: Option<Vec<NovaServerRecord>>,
    pub quotas: Option<Vec<NovaQuotaRecord>>,
    pub limits: Option<Vec<NovaLimitsRecord>>,
    pub instance_action_notifications: Option<Vec<Value>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackPlacementInventory {
    pub providers: Option<Vec<PlacementProviderRecord>>,
    pub flavor_answers: Option<Vec<PlacementFlavorAnswer>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackNetworkInventory {
    pub agents: Option<Vec<NeutronAgentRecord>>,
    pub networks: Option<Vec<NeutronNetworkRecord>>,
    pub subnets: Option<Vec<NeutronSubnetRecord>>,
    pub routers: Option<Vec<NeutronRouterRecord>>,
    pub l3_agents: Option<Vec<NeutronL3AgentRecord>>,
    pub dhcp_agent_networks: Option<Vec<NeutronDhcpAgentNetworksRecord>>,
    pub floating_ips: Option<Vec<NeutronFloatingIpRecord>>,
    pub ip_availabilities: Option<Vec<NeutronSubnetAvailabilityRecord>>,
    pub security_group_count: Option<usize>,
    pub ports: Option<Vec<NeutronPortRecord>>,
    pub vpn_endpoint_group_count: Option<usize>,
    pub vpn_ike_policy_count: Option<usize>,
    pub vpn_ipsec_policy_count: Option<usize>,
    pub vpn_services: Option<Vec<NeutronVpnServiceRecord>>,
    pub vpn_connections: Option<Vec<NeutronVpnConnectionRecord>>,
    pub quotas: Option<Vec<NeutronQuotaRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackVolumeInventory {
    pub services: Option<Vec<CinderServiceRecord>>,
    pub pools: Option<Vec<CinderPoolRecord>>,
    pub volumes: Option<Vec<CinderVolumeRecord>>,
    pub snapshots: Option<Vec<CinderSnapshotRecord>>,
    pub backups: Option<Vec<CinderBackupRecord>>,
    pub limits: Option<Vec<CinderLimitsRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackImageInventory {
    pub images: Option<Vec<GlanceImageRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackBareMetalInventory {
    pub nodes: Option<Vec<IronicNodeRecord>>,
    pub conductors: Option<Vec<IronicConductorRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackOrchestrationInventory {
    pub stacks: Option<Vec<HeatStackRecord>>,
    pub engines: Option<Vec<HeatEngineRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackContainerInfraInventory {
    pub clusters: Option<Vec<MagnumClusterRecord>>,
    pub conductors: Option<Vec<MagnumConductorRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackSharedFileSystemsInventory {
    pub shares: Option<Vec<ManilaShareRecord>>,
    pub services: Option<Vec<ManilaServiceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackLoadBalancerInventory {
    pub load_balancers: Option<Vec<OctaviaLoadBalancerRecord>>,
    pub pools: Option<Vec<OctaviaPoolRecord>>,
    pub amphorae: Option<Vec<OctaviaAmphoraRecord>>,
    pub listeners: Option<Vec<OctaviaListenerRecord>>,
    pub members: Option<Vec<OctaviaMemberRecord>>,
    pub rates: Option<Vec<OctaviaRates>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackDatabaseInventory {
    pub instances: Option<Vec<TroveInstanceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackKeyManagerInventory {
    pub secret_count: Option<usize>,
    pub order_count: Option<usize>,
    pub container_count: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackObjectStoreInventory {
    pub containers: Option<Vec<SwiftContainerRecord>>,
    pub recon_servers: Option<Vec<SwiftReconServerRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackMetricInventory {
    pub status: Option<GnocchiStatusRecord>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackDnsInventory {
    pub zones: Option<Vec<DesignateZoneRecord>>,
    pub recordsets: Option<Vec<DesignateRecordsetRecord>>,
    pub services: Option<Vec<DesignateServiceRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackRatingInventory {
    pub rated: Option<Vec<RatingRowRecord>>,
}

#[derive(Debug, Clone, Default)]
pub struct OpenStackInventoryByService {
    pub identity: Option<OpenStackIdentityInventory>,
    pub compute: Option<OpenStackComputeInventory>,
    pub placement: Option<OpenStackPlacementInventory>,
    pub network: Option<OpenStackNetworkInventory>,
    pub volume: Option<OpenStackVolumeInventory>,
    pub image: Option<OpenStackImageInventory>,
    pub baremetal: Option<OpenStackBareMetalInventory>,
    pub orchestration: Option<OpenStackOrchestrationInventory>,
    pub container_infra: Option<OpenStackContainerInfraInventory>,
    pub rating: Option<OpenStackRatingInventory>,
    pub sharev2: Option<OpenStackSharedFileSystemsInventory>,
    pub load_balancer: Option<OpenStackLoadBalancerInventory>,
    pub database: Option<OpenStackDatabaseInventory>,
    pub key_manager: Option<OpenStackKeyManagerInventory>,
    pub object_store: Option<OpenStackObjectStoreInventory>,
    pub dns: Option<OpenStackDnsInventory>,
    pub gnocchi: Option<OpenStackMetricInventory>,
}

// =========================================================================
// Incremental Nova Instance Reader (`OpenStackInstanceReader.ts`)
// =========================================================================

pub const FULL_INSTANCE_READ_INTERVAL_IN_MS: i64 = 30 * 60_000;
pub const CHANGES_SINCE_OVERLAP_IN_MS: i64 = 2 * 60_000;

#[derive(Debug, Clone)]
pub struct OpenStackInstanceRead {
    pub servers: Vec<NovaServerRecord>,
    pub mode: OpenStackInstanceReadMode,
    pub is_own_project_only: bool,
}

fn format_nova_utc(ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(ms).unwrap_or_else(Utc::now);
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn to_changes_since(date: Option<&str>, now_ms: i64) -> String {
    let parsed = date.and_then(|d| {
        DateTime::parse_from_rfc2822(d)
            .ok()
            .map(|dt| dt.timestamp_millis())
            .or_else(|| parse_openstack_utc_ms(Some(d)))
    });
    let clock = parsed.unwrap_or(now_ms);
    format_nova_utc(clock - CHANGES_SINCE_OVERLAP_IN_MS)
}

async fn list_servers(
    client: &OpenStackServiceClient,
    base_query: OpenStackQuery,
    is_own_project_only: bool,
) -> Result<(OpenStackListAnswer, bool), OpenStackTransportError> {
    let run = |own_only: bool| {
        let mut q = base_query.clone();
        if !own_only {
            q.push(("all_tenants".to_string(), OpenStackQueryValue::str("1")));
        }
        client.list(OpenStackListOptions {
            read: "servers".to_string(),
            path: "/servers/detail".to_string(),
            key: "servers".to_string(),
            paging: OpenStackPaging::Links,
            query: q,
            id_field: None,
            url: None,
        })
    };

    if is_own_project_only {
        return Ok((run(true).await?, true));
    }
    match run(false).await {
        Ok(ans) => Ok((ans, false)),
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused,
            ..
        }) => Ok((run(true).await?, true)),
        Err(err) => Err(err),
    }
}

fn apply_servers(servers: &mut HashMap<String, NovaServerRecord>, items: &[Value]) {
    for item in items {
        let Some(server) = to_nova_server(item) else {
            continue;
        };
        if matches!(server.status.as_deref(), Some("DELETED" | "SOFT_DELETED")) {
            servers.remove(&server.id);
            continue;
        }
        servers.insert(server.id.clone(), server);
    }
}

pub async fn read_openstack_instances(
    client: &OpenStackServiceClient,
    memory: &OpenStackCollectorMemory,
    state_key: &str,
    full_read_interval_in_ms: Option<i64>,
) -> Result<OpenStackInstanceRead, OpenStackTransportError> {
    let now = client.now();
    let state = memory.get_instance_state(state_key, now);
    let full_interval = full_read_interval_in_ms.unwrap_or(FULL_INSTANCE_READ_INTERVAL_IN_MS);

    let read_what_changed = |mut known: OpenStackInstanceState| async move {
        let (answer, own_only) = list_servers(
            client,
            vec![(
                "changes-since".to_string(),
                OpenStackQueryValue::str(known.cursor.clone()),
            )],
            known.is_own_project_only,
        )
        .await?;
        apply_servers(&mut known.servers, &answer.items);
        known.cursor = to_changes_since(answer.date.as_deref(), now);
        known.is_own_project_only = own_only;
        known.last_used_at = now;
        let servers: Vec<NovaServerRecord> = known.servers.values().cloned().collect();
        memory.set_instance_state(state_key.to_string(), known);
        Ok(OpenStackInstanceRead {
            servers,
            mode: OpenStackInstanceReadMode::Incremental,
            is_own_project_only: own_only,
        })
    };

    if let Some(known) = state.as_ref() {
        if now - known.last_full_read_at < full_interval {
            return read_what_changed(known.clone()).await;
        }
    }

    let (answer, own_only) = match list_servers(client, Vec::new(), false).await {
        Ok(res) => res,
        Err(OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Failing,
            ..
        }) => {
            if let Some(known) = state {
                return read_what_changed(known).await;
            }
            return Err(OpenStackTransportError::Api {
                kind: OpenStackApiErrorKind::Failing,
                status: 500,
                url: format!("{}/servers/detail", client.base_url),
                message: format!("{} failed to list servers.", client.describe()),
            });
        }
        Err(err) => return Err(err),
    };

    let mut servers = HashMap::new();
    apply_servers(&mut servers, &answer.items);
    let list: Vec<NovaServerRecord> = servers.values().cloned().collect();
    memory.set_instance_state(
        state_key.to_string(),
        OpenStackInstanceState {
            servers,
            last_full_read_at: now,
            cursor: to_changes_since(answer.date.as_deref(), now),
            is_own_project_only: own_only,
            last_used_at: now,
        },
    );
    Ok(OpenStackInstanceRead {
        servers: list,
        mode: OpenStackInstanceReadMode::Full,
        is_own_project_only: own_only,
    })
}

// =========================================================================
// Nova Instance Actions & OTLP ResourceLogs (`OpenStackInstanceActions.ts`)
// =========================================================================

pub const MAX_SERVERS_READ_PER_COLLECTION: usize = OPENSTACK_INSTANCE_ACTION_READS_PER_COLLECTION;
pub const MAX_ACTIONS_READ_PER_SERVER: usize = 10;
pub const MAX_SERVERS_LEFT_FOR_LATER: usize = OPENSTACK_INSTANCE_ACTION_READS_LEFT_FOR_LATER;
pub const MAX_ACTIONS_REMEMBERED: usize = 2_000;
pub const FIRST_READ_LOOKBACK_IN_MS: i64 = 15 * 60_000;

fn step_of_action(action: &str) -> &str {
    match action {
        "stop" => "power_off",
        "start" => "power_on",
        "confirmResize" => "resize_confirm",
        "revertResize" => "resize_revert",
        "live-migration" => "live_migration",
        "createImage" => "snapshot",
        "createBackup" => "backup",
        "attach_volume" => "volume_attach",
        "detach_volume" => "volume_detach",
        "swap_volume" => "volume_swap",
        "attach_interface" => "interface_attach",
        "detach_interface" => "interface_detach",
        "shelveOffload" => "shelve_offload",
        other => other,
    }
}

#[derive(Debug, Clone)]
pub struct LeftForLater {
    pub id: String,
    pub since: String,
}

#[derive(Debug, Clone)]
struct OpenStackInstanceActionState {
    cursor: String,
    later: Vec<LeftForLater>,
    said: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct OpenStackInstanceActionRead {
    pub notifications: Vec<Value>,
    pub servers_read: usize,
    pub servers_left_for_later: usize,
}

#[derive(Debug, Clone)]
pub struct NovaInstanceActionRecord {
    pub action: String,
    pub request_id: String,
    pub user_id: Option<String>,
    pub project_id: Option<String>,
    pub message: Option<String>,
    pub start_time: Option<String>,
    pub updated_at: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NovaFailedStep {
    pub event: Option<String>,
    pub details: Option<String>,
}

pub fn to_nova_instance_action(item: &Value) -> Option<NovaInstanceActionRecord> {
    let action = json_to_non_empty_text(item.get("action"))?;
    let request_id = json_to_non_empty_text(item.get("request_id"))?;
    Some(NovaInstanceActionRecord {
        action,
        request_id,
        user_id: json_to_non_empty_text(item.get("user_id")),
        project_id: json_to_non_empty_text(item.get("project_id")),
        message: json_to_non_empty_text(item.get("message")),
        start_time: json_to_non_empty_text(item.get("start_time")),
        updated_at: json_to_non_empty_text(item.get("updated_at")),
    })
}

pub fn to_nova_failed_step(body: &Map<String, Value>) -> Option<NovaFailedStep> {
    let events = obj_ref(body.get("instanceAction"))
        .and_then(|a| a.get("events"))
        .and_then(Value::as_array)?;
    for event in events {
        let Some(res) = json_to_non_empty_text(event.get("result")) else {
            continue;
        };
        if res.eq_ignore_ascii_case("error") {
            return Some(NovaFailedStep {
                event: json_to_non_empty_text(event.get("event")),
                details: json_to_non_empty_text(event.get("details")),
            });
        }
    }
    None
}

fn action_time(action: &NovaInstanceActionRecord) -> Option<i64> {
    parse_openstack_utc_ms(action.updated_at.as_deref())
        .or_else(|| parse_openstack_utc_ms(action.start_time.as_deref()))
}

fn is_server_failed(server: &NovaServerRecord) -> bool {
    server.status.as_deref() == Some("ERROR")
}

pub fn choose_servers_to_read(
    servers: &[NovaServerRecord],
    since: &str,
    later: &[LeftForLater],
    limit: usize,
) -> (Vec<(NovaServerRecord, String)>, Vec<LeftForLater>) {
    let since_ms = parse_openstack_utc_ms(Some(since));
    let later_by_id: HashMap<&str, &str> = later
        .iter()
        .map(|l| (l.id.as_str(), l.since.as_str()))
        .collect();

    let mut due: Vec<(NovaServerRecord, String)> = Vec::new();
    for server in servers {
        if let Some(left_since) = later_by_id.get(server.id.as_str()) {
            due.push((server.clone(), (*left_since).to_string()));
        } else if let (Some(updated), Some(since_t)) = (
            parse_openstack_utc_ms(server.updated_at.as_deref()),
            since_ms,
        ) {
            if updated >= since_t {
                due.push((server.clone(), since.to_string()));
            }
        }
    }

    due.sort_by(|a, b| {
        let af = is_server_failed(&a.0);
        let bf = is_server_failed(&b.0);
        bf.cmp(&af).then_with(|| {
            let at = parse_openstack_utc_ms(a.0.updated_at.as_deref()).unwrap_or(0);
            let bt = parse_openstack_utc_ms(b.0.updated_at.as_deref()).unwrap_or(0);
            bt.cmp(&at)
        })
    });

    let split_at = limit.min(due.len());
    let rest = due.split_off(split_at);
    let left_over = rest
        .into_iter()
        .take(MAX_SERVERS_LEFT_FOR_LATER)
        .map(|(s, since)| LeftForLater { id: s.id, since })
        .collect();
    (due, left_over)
}

pub fn to_instance_action_notification(
    server: &NovaServerRecord,
    action: &NovaInstanceActionRecord,
    failed_step: Option<&NovaFailedStep>,
    fault_message: Option<&str>,
    has_failed: bool,
) -> Value {
    let failed = action.message.is_some() || has_failed;
    let step = step_of_action(&action.action);
    let reason: Option<String> = failed_step
        .and_then(|s| s.details.clone())
        .or_else(|| fault_message.map(ToString::to_string))
        .or_else(|| {
            failed_step
                .and_then(|s| s.event.as_deref())
                .map(|ev| format!("Nova's step {ev} failed."))
        });

    let mut data_obj = json!({
        "uuid": server.id,
        "display_name": server.name.as_deref().unwrap_or(""),
        "node": server.hypervisor_hostname.as_deref().unwrap_or(""),
        "tenant_id": action.project_id.as_deref().or(server.tenant_id.as_deref()).unwrap_or(""),
        "user_id": action.user_id.as_deref().unwrap_or(""),
        "request_id": action.request_id,
        "state": server.status.as_deref().unwrap_or("").to_ascii_lowercase(),
    });
    if failed {
        if let Some(reason_text) = reason {
            if let Some(obj) = data_obj.as_object_mut() {
                obj.insert(
                    "fault".to_string(),
                    json!({ "nova_object.data": { "exception_message": reason_text } }),
                );
            }
        }
    }

    json!({
        "message_id": format!(
            "{OPENSTACK_PROBE_ACTION_MESSAGE_PREFIX}{}/{}/{}",
            server.id,
            action.request_id,
            if failed { "failed" } else { "done" }
        ),
        "event_type": format!("instance.{step}.{}", if failed { "error" } else { "end" }),
        "priority": if failed { "ERROR" } else { "INFO" },
        "publisher_id": "nova-api",
        "timestamp": action.updated_at.as_deref().or(action.start_time.as_deref()).unwrap_or(""),
        "payload": {
            "nova_object.data": data_obj,
        }
    })
}

fn is_action_answer(err: &OpenStackTransportError) -> bool {
    matches!(
        err,
        OpenStackTransportError::Api {
            kind: OpenStackApiErrorKind::Refused | OpenStackApiErrorKind::Absent,
            ..
        }
    )
}

async fn read_failed_step(
    client: &OpenStackServiceClient,
    server_id: &str,
    request_id: &str,
) -> Result<Option<NovaFailedStep>, OpenStackTransportError> {
    let path = format!(
        "/servers/{}/os-instance-actions/{}",
        encode_uri_component(server_id),
        encode_uri_component(request_id)
    );
    match client
        .get(OpenStackGetOptions {
            read: "an instance's failed action".to_string(),
            path: Some(path),
            ..Default::default()
        })
        .await
    {
        Ok(ans) => Ok(to_nova_failed_step(&ans.body)),
        Err(err) if is_action_answer(&err) => Ok(None),
        Err(err) => Err(err),
    }
}

async fn read_server_actions(
    client: &OpenStackServiceClient,
    server: &NovaServerRecord,
    since: &str,
    can_ask_for_changes: bool,
    said: &mut HashSet<String>,
    said_order: &mut Vec<String>,
    notifications: &mut Vec<Value>,
) -> Result<(), OpenStackTransportError> {
    let query = if can_ask_for_changes {
        vec![("changes-since".to_string(), OpenStackQueryValue::str(since))]
    } else {
        Vec::new()
    };
    let answer = match client
        .list(OpenStackListOptions {
            read: "an instance's actions".to_string(),
            path: format!(
                "/servers/{}/os-instance-actions",
                encode_uri_component(&server.id)
            ),
            key: "instanceActions".to_string(),
            paging: OpenStackPaging::None,
            query,
            id_field: Some("request_id".to_string()),
            url: None,
        })
        .await
    {
        Ok(ans) => ans,
        Err(err) if is_action_answer(&err) => return Ok(()),
        Err(err) => return Err(err),
    };

    let since_time = parse_openstack_utc_ms(Some(since));
    let mut actions: Vec<NovaInstanceActionRecord> = answer
        .items
        .iter()
        .filter_map(to_nova_instance_action)
        .filter(|a| match (action_time(a), since_time) {
            (Some(t), Some(s)) => t >= s,
            _ => false,
        })
        .collect();

    actions.sort_by_key(|a| action_time(a).unwrap_or(0));
    if actions.len() > MAX_ACTIONS_READ_PER_SERVER {
        let drain = actions.len() - MAX_ACTIONS_READ_PER_SERVER;
        actions.drain(0..drain);
    }

    let newest_idx = actions.len().checked_sub(1);
    let has_failed_at = |idx: usize, action: &NovaInstanceActionRecord| -> bool {
        action.message.is_some()
            || (Some(idx) == newest_idx && is_server_failed(server) && server.task_state.is_none())
    };
    let newest_failure_idx = actions
        .iter()
        .enumerate()
        .filter(|(i, a)| has_failed_at(*i, a))
        .map(|(i, _)| i)
        .next_back();

    for (idx, action) in actions.iter().enumerate() {
        let failed = has_failed_at(idx, action);
        let key = format!(
            "{}/{}/{}",
            server.id,
            action.request_id,
            if failed { "failed" } else { "done" }
        );
        if said.contains(&key) {
            continue;
        }
        if !failed && server.task_state.is_some() {
            continue;
        }

        let failed_step = if action.message.is_some() {
            read_failed_step(client, &server.id, &action.request_id).await?
        } else {
            None
        };
        let fault_message = if Some(idx) == newest_failure_idx {
            server.fault_message.as_deref()
        } else {
            None
        };

        notifications.push(to_instance_action_notification(
            server,
            action,
            failed_step.as_ref(),
            fault_message,
            failed,
        ));
        if said.insert(key.clone()) {
            said_order.push(key);
        }
    }

    Ok(())
}

pub async fn read_openstack_instance_actions(
    client: &OpenStackServiceClient,
    memory: &OpenStackCollectorMemory,
    state_key: &str,
    servers: &[NovaServerRecord],
    can_ask_for_changes: bool,
    next_cursor: Option<&str>,
) -> Result<OpenStackInstanceActionRead, OpenStackTransportError> {
    let now = client.now();
    let state = memory
        .recall::<OpenStackInstanceActionState>(state_key, INSTANCE_STATE_IDLE_TIMEOUT_IN_MS, now)
        .unwrap_or_else(|| OpenStackInstanceActionState {
            cursor: format_nova_utc(now - FIRST_READ_LOOKBACK_IN_MS),
            later: Vec::new(),
            said: Vec::new(),
        });

    let (to_read, mut later) = choose_servers_to_read(
        servers,
        &state.cursor,
        &state.later,
        MAX_SERVERS_READ_PER_COLLECTION,
    );

    let mut notifications = Vec::new();
    let mut said: HashSet<String> = state.said.iter().cloned().collect();
    let mut said_order: Vec<String> = state.said;
    let mut servers_read = 0usize;

    for (idx, (server, since)) in to_read.iter().enumerate() {
        match read_server_actions(
            client,
            server,
            since,
            can_ask_for_changes,
            &mut said,
            &mut said_order,
            &mut notifications,
        )
        .await
        {
            Ok(()) => servers_read += 1,
            Err(
                OpenStackTransportError::BudgetExceeded(_) | OpenStackTransportError::Api { .. },
            ) => {
                for (left_server, left_since) in &to_read[idx..] {
                    later.push(LeftForLater {
                        id: left_server.id.clone(),
                        since: left_since.clone(),
                    });
                }
                break;
            }
            Err(err) => return Err(err),
        }
    }

    if later.len() > MAX_SERVERS_LEFT_FOR_LATER {
        later.truncate(MAX_SERVERS_LEFT_FOR_LATER);
    }
    if said_order.len() > MAX_ACTIONS_REMEMBERED {
        let drop = said_order.len() - MAX_ACTIONS_REMEMBERED;
        said_order.drain(0..drop);
    }
    let servers_left_for_later = later.len();

    memory.remember(
        state_key.to_string(),
        OpenStackInstanceActionState {
            cursor: next_cursor
                .map(ToString::to_string)
                .unwrap_or_else(|| format_nova_utc(now - CHANGES_SINCE_OVERLAP_IN_MS)),
            later,
            said: said_order,
        },
        now,
    );

    Ok(OpenStackInstanceActionRead {
        notifications,
        servers_read,
        servers_left_for_later,
    })
}

/// Builds OTLP/JSON `resourceLogs` from region-grouped Nova instance action notifications
/// (`buildOpenStackInstanceActionLogs`).
pub fn build_openstack_instance_action_logs(
    by_region: &[(String, Vec<Value>)],
    scope_version: &str,
    now_ms: i64,
) -> Vec<Value> {
    let mut resource_logs = Vec::new();
    for (region_name, notifications) in by_region {
        if notifications.is_empty() {
            continue;
        }
        let log_records: Vec<Value> = notifications
            .iter()
            .map(|notif| {
                let failed = notif.get("priority").and_then(Value::as_str) == Some("ERROR");
                let at_ms = parse_openstack_utc_ms(notif.get("timestamp").and_then(Value::as_str))
                    .unwrap_or(now_ms);
                let nanos = (at_ms as i128).saturating_mul(1_000_000);
                json!({
                    "timeUnixNano": nanos.to_string(),
                    "severityNumber": if failed { 17 } else { 9 },
                    "severityText": if failed { "ERROR" } else { "INFO" },
                    "body": { "stringValue": notif.to_string() },
                })
            })
            .collect();
        resource_logs.push(json!({
            "resource": {
                "attributes": [{
                    "key": "openstack.region.name",
                    "value": { "stringValue": region_name }
                }]
            },
            "scopeLogs": [{
                "scope": {
                    "name": "oneuptime-probe-openstack",
                    "version": scope_version,
                },
                "logRecords": log_records,
            }]
        }));
    }
    resource_logs
}
