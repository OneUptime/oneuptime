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

mod containers;

pub use containers::*;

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
