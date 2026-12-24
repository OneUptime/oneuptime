//! The map itself: which devices are cabled to which, out of what they, their controllers and
//! the people of the project say (`NetworkTopologyUtil.buildTopology`).
//!
//! A cable is known from four sources: the neighbours a device reports over LLDP and CDP, the
//! links its network controller reports, the MAC addresses a switch learned on a port, and the
//! links people draw or write a rule for. What several of them say of one pair of devices is one
//! line that carries the best of each.
//!
//! A neighbour is a device of the project when what it says of itself names exactly one: by
//! name, by serial number, by MAC, by address, last by the first label of its host name. A key
//! two devices answer to names neither, because a cable drawn to the wrong device is worse than
//! one not drawn. Whoever matches nobody is drawn as what it calls itself, once, however many
//! devices report it.

use super::identity::{cisco_phone_mac, is_ipv4_address, looks_like_ipv4, meraki_name};
use super::roles::{
    role_given_or_seen, role_of_device, role_of_endpoint, ConfiguredRole, RoleIndex, RoleStamp,
    Signals,
};
use crate::network_controller::meraki::normalize_mac;
use crate::network_site_rollup::{
    is_monitor_backed, reachability_by_polls, LastPolls, Reachability,
};
use chrono::{DateTime, Duration, Utc};
use ou_model_hooks::js;
use ou_network_events::device_text::{name_in_former_writing, readable_name};
use serde::{Deserialize, Serialize};
use serde_json::Number;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

/// The most discovered devices one map draws (`ENDPOINT_RENDER_CAP`).
pub(super) const MAX_ENDPOINT_NODES: usize = 2000;

/// How long a switch's sighting of a device is current (`ENDPOINT_WALK_WINDOW_MS`).
const WALK_SIGHTING_MINUTES: i64 = 60;
/// How long a network controller's is, which is read far less often
/// (`CONTROLLER_SIGHTING_CURRENT_FOR_MS`).
const CONTROLLER_SIGHTING_MINUTES: i64 = 6 * 60;

/// Whether a device or a link works.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Up,
    Down,
    /// Nothing has said yet.
    Unknown,
}

/// Who says that two devices are linked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Protocol {
    Lldp,
    Cdp,
    /// A switch, which learned the device's MAC on a port.
    Fdb,
    /// People, by a link they drew or by a rule.
    Manual,
}

/// What a device says over LLDP of a neighbour (`LldpNeighbor`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct LldpNeighbor {
    pub local_interface_index: Option<i64>,
    pub remote_chassis_id: Option<String>,
    pub remote_port_id: Option<String>,
    pub remote_sys_name: Option<String>,
    pub remote_ip_address: Option<String>,
}

/// What a device says over CDP of a neighbour (`CdpNeighbor`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct CdpNeighbor {
    pub local_interface_index: Option<i64>,
    pub remote_device_id: Option<String>,
    pub remote_port_id: Option<String>,
    pub remote_platform: Option<String>,
    pub remote_ip_address: Option<String>,
}

/// What its network controller says a device is cabled to (`NetworkDeviceControllerLink`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(super) struct ControllerLink {
    pub port: Option<String>,
    pub peer_device_id: Option<String>,
    pub peer_name: Option<String>,
    pub peer_port: Option<String>,
    pub peer_mac: Option<String>,
    pub peer_ip: Option<String>,
    pub peer_platform: Option<String>,
    pub protocols: Vec<Protocol>,
}

/// The monitor a device takes its status from, when nothing checks it
/// (`NetworkTopologyMonitorNotChecked`).
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(test, derive(Deserialize))]
#[serde(rename_all = "camelCase")]
pub(super) struct MonitorNotChecked {
    pub monitor_id: String,
    pub reason: String,
}

/// A device of the project (`TopologyDeviceInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Device {
    pub id: String,
    pub name: String,
    pub hostname: Option<String>,
    pub sys_name: Option<String>,
    pub is_reachable: Option<bool>,
    pub last_polled_at: Option<DateTime<Utc>>,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub polling_interval_in_minutes: Option<f64>,
    pub monitoring_method: Option<String>,
    pub interfaces_up: Option<i64>,
    pub interfaces_down: Option<i64>,
    pub vendor: Option<String>,
    pub device_model: Option<String>,
    pub sys_descr: Option<String>,
    pub sys_object_id: Option<String>,
    /// The key of the role somebody gave it.
    pub device_role: Option<String>,
    pub serial_number: Option<String>,
    /// What the monitor it takes its status from says.
    pub monitor_status: Option<Status>,
    /// Whether its interfaces are walked: LLDP and CDP are read with them.
    pub is_neighbor_discovery_enabled: Option<bool>,
    /// Of its interfaces.
    pub mac_addresses: Vec<String>,
    /// Its own, typed or learned.
    pub mac_address: Option<String>,
    pub site_id: Option<String>,
    pub lldp_neighbors: Vec<LldpNeighbor>,
    pub cdp_neighbors: Vec<CdpNeighbor>,
    pub controller_links: Vec<ControllerLink>,
    pub controller_provider: Option<String>,
    pub is_endpoint_collection_enabled: Option<bool>,
    pub is_described_by_controller: Option<bool>,
    pub monitor_not_checked: Option<MonitorNotChecked>,
}

/// An interface of a device (`TopologyInterfaceInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Interface {
    pub network_device_id: String,
    pub interface_index: i64,
    pub name: Option<String>,
    pub is_operationally_up: Option<bool>,
    pub is_administratively_up: Option<bool>,
    pub speed_in_mbps: Option<Number>,
    pub utilization_percent: Option<Number>,
    pub in_rate_mbps: Option<Number>,
    pub out_rate_mbps: Option<Number>,
    pub errors_per_second: Option<Number>,
}

/// A device a switch or a controller has seen on a port (`TopologyEndpointInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Endpoint {
    pub id: String,
    pub mac_address: String,
    pub ip_address: Option<String>,
    pub vendor: Option<String>,
    pub classification: Option<String>,
    pub vlan_id: Option<i64>,
    pub attached_network_device_id: Option<String>,
    pub attached_interface_index: Option<i64>,
    pub attached_port_name: Option<String>,
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The site of the switch that saw it.
    pub site_id: Option<String>,
    pub hostname: Option<String>,
    /// The controller that saw it, if one did.
    pub attachment_source: Option<String>,
}

/// A link people drew or wrote a rule for (`TopologyManualLinkInput`).
#[derive(Debug, Clone, Default)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Link {
    pub from_device_id: String,
    pub to_device_id: String,
    pub name: Option<String>,
    pub from_port_name: Option<String>,
    pub to_port_name: Option<String>,
    pub monitor_status: Option<Status>,
    pub parent_device_id: Option<String>,
}

/// All a map is built from.
#[derive(Debug, Default)]
#[cfg_attr(test, derive(Deserialize))]
#[cfg_attr(test, serde(rename_all = "camelCase", default))]
pub(super) struct Sources {
    pub devices: Vec<Device>,
    pub interfaces: Vec<Interface>,
    pub endpoints: Vec<Endpoint>,
    pub links: Vec<Link>,
    /// The nodes the project has taken off the map.
    pub hidden: HashSet<String>,
    pub roles: Vec<ConfiguredRole>,
}

/// What is drawn (`NetworkTopologyNodeKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    /// A device of the project.
    Device,
    /// Somebody a device calls its neighbour.
    Unmanaged,
    /// A device seen on a port.
    Endpoint,
}

/// What could place a device nothing links (`NetworkTopologyNodePlacementDiagnostics`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Placement {
    pub has_mac_address: bool,
    pub has_address_key: bool,
    pub site_endpoint_collector_count: usize,
    pub site_controller_device_count: usize,
}

/// Why a device has the links it has (`NetworkTopologyNodeDiagnostics`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Diagnostics {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_neighbor_discovery_enabled: Option<bool>,
    pub reported_neighbor_count: usize,
    pub unmatched_neighbor_identifiers: Vec<String>,
    pub placement: Placement,
}

/// One node (`NetworkTopologyNode`).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Node {
    pub id: String,
    pub name: String,
    pub is_managed: bool,
    pub kind: Kind,
    pub role: &'static str,
    pub status: Status,
    #[serde(flatten)]
    pub stamp: RoleStamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_not_checked: Option<MonitorNotChecked>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interfaces_up: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interfaces_down: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub classification: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlan_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub diagnostics: Option<Diagnostics>,
}

impl Node {
    fn new(id: String, name: String, kind: Kind, role: &'static str, status: Status) -> Self {
        Self {
            id,
            name,
            is_managed: kind == Kind::Device,
            kind,
            role,
            status,
            stamp: RoleStamp::default(),
            monitor_not_checked: None,
            interfaces_up: None,
            interfaces_down: None,
            sys_name: None,
            vendor: None,
            device_model: None,
            mac_address: None,
            ip_address: None,
            classification: None,
            vlan_id: None,
            hostname: None,
            diagnostics: None,
        }
    }

    /// What a switch or a controller has seen of the device, where nothing else says it
    /// (`stampAdoptedIdentity`).
    fn learn(&mut self, seen: &Endpoint) {
        if is_blank(&self.mac_address) {
            self.mac_address = normalize_mac(&seen.mac_address).or(self.mac_address.take());
        }
        if is_blank(&self.ip_address) {
            self.ip_address = said(&seen.ip_address)
                .map(str::to_string)
                .or(self.ip_address.take());
        }
        self.vlan_id = self.vlan_id.or(seen.vlan_id);
        if is_blank(&self.hostname) {
            if let Some(hostname) = said(&seen.hostname).filter(|name| *name != self.name) {
                self.hostname = Some(hostname.to_string());
            }
        }
    }

    /// Whether a switch that learned the node's MAC on a port is above it: not when it is itself
    /// at the core of the network, nor when it is a switch (`isLearningSwitchTheParent`).
    fn hangs_off_its_switch(&self) -> bool {
        let is_core = self
            .stamp
            .is_core_layer_role
            .unwrap_or(matches!(self.role, "router" | "firewall" | "loadBalancer"));
        let role = self.stamp.role_key.as_deref().unwrap_or(self.role);
        !is_core && !js::trim(role).eq_ignore_ascii_case("switch")
    }
}

/// The interface a link ends at (`NetworkTopologyEdgeEndpoint`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Port {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_index: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_operationally_up: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_administratively_up: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_in_mbps: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub utilization_percent: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_rate_mbps: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_rate_mbps: Option<Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub errors_per_second: Option<Number>,
}

impl Port {
    fn of(interface: &Interface) -> Self {
        Self {
            interface_index: Some(interface.interface_index),
            interface_name: interface.name.clone(),
            is_operationally_up: interface.is_operationally_up,
            is_administratively_up: interface.is_administratively_up,
            // An agent that knows no speed says 0.
            speed_in_mbps: interface
                .speed_in_mbps
                .clone()
                .filter(|speed| speed.as_f64().is_some_and(|speed| speed > 0.0)),
            utilization_percent: interface.utilization_percent.clone(),
            in_rate_mbps: interface.in_rate_mbps.clone(),
            out_rate_mbps: interface.out_rate_mbps.clone(),
            errors_per_second: interface.errors_per_second.clone(),
        }
    }

    /// What this one leaves open, as `other` says it (`mergeEndpoints`).
    fn or(self, other: Self) -> Self {
        Self {
            interface_index: self.interface_index.or(other.interface_index),
            interface_name: self.interface_name.or(other.interface_name),
            is_operationally_up: self.is_operationally_up.or(other.is_operationally_up),
            is_administratively_up: self.is_administratively_up.or(other.is_administratively_up),
            speed_in_mbps: self.speed_in_mbps.or(other.speed_in_mbps),
            utilization_percent: self.utilization_percent.or(other.utilization_percent),
            in_rate_mbps: self.in_rate_mbps.or(other.in_rate_mbps),
            out_rate_mbps: self.out_rate_mbps.or(other.out_rate_mbps),
            errors_per_second: self.errors_per_second.or(other.errors_per_second),
        }
    }
}

fn either_port(first: Option<Port>, second: Option<Port>) -> Option<Port> {
    match (first, second) {
        (Some(first), Some(second)) => Some(first.or(second)),
        (first, second) => first.or(second),
    }
}

/// One link (`NetworkTopologyEdge`).
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Edge {
    pub from_node_id: String,
    pub to_node_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_port: Option<String>,
    pub protocols: Vec<Protocol>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from_interface: Option<Port>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_interface: Option<Port>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub monitor_state: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The end that is above the other, when somebody or a switch's tables say so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_node_id: Option<String>,
    /// The switch that learned the other end's MAC.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub learned_by_node_id: Option<String>,
    /// The network controller that reported it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reported_by: Option<String>,
}

impl Edge {
    fn is_also_said_by(&mut self, protocols: &[Protocol]) {
        for protocol in protocols {
            if !self.protocols.contains(protocol) {
                self.protocols.push(*protocol);
            }
        }
    }
}

/// The map (`TopologyBuildResult`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Seen on no port of a device of this map.
    pub dropped_endpoint_count: usize,
    pub endpoints_truncated: bool,
    /// Seen on a port, and one of the devices or neighbours already drawn.
    pub adopted_endpoint_count: usize,
    pub suppressed_node_count: usize,
}

/// The first text that says something (`a || b`).
fn said(text: &Option<String>) -> Option<&str> {
    text.as_deref().filter(|text| !text.is_empty())
}

fn is_blank(text: &Option<String>) -> bool {
    said(text).is_none()
}

fn owned(text: Option<&str>) -> Option<String> {
    text.map(str::to_string)
}

/// `a = a || b`.
fn fill(text: &mut Option<String>, with: Option<&str>) {
    if is_blank(text) {
        if let Some(with) = with {
            *text = Some(with.to_string());
        }
    }
}

/// A text as a key: trimmed, in lower case (`normalizeKey`). One device may be read by a probe that
/// wrote names in hex and its neighbour by one that does not (#17787), and the ID of a port is
/// still written so.
fn key_text(text: Option<&str>) -> Option<String> {
    let key = js::trim(&readable_name(text?)).to_lowercase();
    (!key.is_empty()).then_some(key)
}

/// How a device can be recognised, the strongest evidence first (`MatchKeyKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum KeyKind {
    /// What it is called: its system name, its host name, the name people gave it.
    Name,
    Serial,
    Mac,
    Ip,
    /// The first label of its host name: `sw01` of `sw01.corp.example`.
    ShortHost,
}

impl KeyKind {
    /// Whether two reports with one such key speak of one neighbour. An address or a short name
    /// is not enough: every branch has a `10.0.0.1` and an `sw01` (`PEER_IDENTITY_KINDS`).
    fn names_a_neighbor(self) -> bool {
        matches!(self, Self::Name | Self::Serial | Self::Mac)
    }
}

type Key = (KeyKind, String);

/// The first label of a host name; none of an address or a MAC (`shortHostKey`).
fn short_host(key: &str) -> Option<String> {
    if looks_like_ipv4(key) || normalize_mac(key).is_some() {
        return None;
    }
    let label = key.split('.').next().unwrap_or_default();
    (!label.is_empty()).then(|| label.to_string())
}

/// All a device answers to (`matchKeysForDevice`).
fn keys_of_device(device: &Device) -> Vec<Key> {
    let mut keys = Vec::new();
    for name in [
        device.sys_name.as_deref(),
        device.hostname.as_deref(),
        Some(device.name.as_str()),
    ] {
        let Some(name) = key_text(name) else {
            continue;
        };
        keys.extend(short_host(&name).map(|label| (KeyKind::ShortHost, label)));
        keys.push((KeyKind::Name, name));
    }
    // Never its name: a name that looks like an address says nothing of where the device answers.
    for address in [&device.hostname, &device.sys_name] {
        let address = key_text(address.as_deref()).filter(|address| is_ipv4_address(address));
        keys.extend(address.map(|address| (KeyKind::Ip, address)));
    }
    let serial = key_text(device.serial_number.as_deref());
    keys.extend(serial.map(|serial| (KeyKind::Serial, serial)));
    let macs = device.mac_addresses.iter().chain(&device.mac_address);
    keys.extend(
        macs.filter_map(|mac| normalize_mac(mac))
            .map(|mac| (KeyKind::Mac, mac)),
    );
    keys
}

/// What one identifier a neighbour gives may be: nothing says whether it is a name, a serial
/// number or a MAC (`candidateKeysForIdentifier`).
fn keys_of_identifier(identifier: &str) -> Vec<Key> {
    let Some(text) = key_text(Some(identifier)) else {
        return Vec::new();
    };
    let mac = normalize_mac(identifier).or_else(|| cisco_phone_mac(&text));
    let label = short_host(&text);
    let mut keys = vec![(KeyKind::Name, text.clone()), (KeyKind::Serial, text)];
    keys.extend(mac.map(|mac| (KeyKind::Mac, mac)));
    keys.extend(label.map(|label| (KeyKind::ShortHost, label)));
    keys
}

/// What one device, or its controller, says of one neighbour (`NeighborClaim`), and whom it
/// turned out to be (`ResolvedClaim`).
struct Claim<'a> {
    /// The device that says it, by its place in the list.
    device: usize,
    protocols: Vec<Protocol>,
    /// What the neighbour gives of itself, the strongest first.
    identifiers: Vec<String>,
    display_name: Option<String>,
    /// Its name as it gives it, if it gives one.
    advertised_name: Option<&'a str>,
    local_interface_index: Option<i64>,
    local_port_name: Option<&'a str>,
    remote_port_id: Option<&'a str>,
    remote_platform: Option<String>,
    remote_ip_address: Option<String>,
    /// The device the far end is, when the controller knows.
    peer_device_id: Option<&'a str>,
    reported_by: Option<&'a str>,
    /// The device of the project it is.
    matched: Option<usize>,
    /// What tells that two reports speak of one neighbour.
    aliases: Vec<Key>,
}

impl<'a> Claim<'a> {
    /// A neighbour that gives `name`, `other` and `address` of itself.
    fn new(
        device: usize,
        protocols: Vec<Protocol>,
        name: Option<&'a str>,
        other: Option<&'a str>,
        address: Option<&str>,
    ) -> Self {
        let read = name.and_then(meraki_name);
        let identifiers = name
            .map(str::to_string)
            .into_iter()
            .chain(read.as_ref().map(|read| read.name.clone()))
            .chain(other.map(str::to_string))
            .collect();
        let remote_platform = read.as_ref().map(|read| format!("Meraki {}", read.model));
        Self {
            device,
            protocols,
            identifiers,
            display_name: read
                .map(|read| read.name)
                .or_else(|| owned(name))
                .or_else(|| owned(other)),
            advertised_name: name,
            local_interface_index: None,
            local_port_name: None,
            remote_port_id: None,
            remote_platform,
            remote_ip_address: key_text(address),
            peer_device_id: None,
            reported_by: None,
            matched: None,
            aliases: Vec::new(),
        }
    }

    /// Every key it could be found by, the strongest kind first (`candidateKeysForClaim`).
    fn candidates(&self) -> Vec<Key> {
        let mut keys: Vec<Key> = Vec::new();
        let address = self
            .remote_ip_address
            .iter()
            .filter(|address| is_ipv4_address(address))
            .map(|address| (KeyKind::Ip, address.clone()));
        for key in self
            .identifiers
            .iter()
            .flat_map(|identifier| keys_of_identifier(identifier))
            .chain(address)
        {
            if !keys.contains(&key) {
                keys.push(key);
            }
        }
        keys.sort_by_key(|(kind, _)| *kind);
        keys
    }
}

/// What a device says of its neighbours, LLDP first, and last what its controller says: a
/// reading hours old is not to name a port over one a minute old (`neighborClaimsForDevice`).
fn claims_of(at: usize, device: &Device) -> Vec<Claim<'_>> {
    let mut claims = Vec::new();
    for neighbor in &device.lldp_neighbors {
        claims.push(Claim {
            local_interface_index: neighbor.local_interface_index,
            remote_port_id: said(&neighbor.remote_port_id),
            ..Claim::new(
                at,
                vec![Protocol::Lldp],
                said(&neighbor.remote_sys_name),
                said(&neighbor.remote_chassis_id),
                neighbor.remote_ip_address.as_deref(),
            )
        });
    }
    for neighbor in &device.cdp_neighbors {
        let claim = Claim::new(
            at,
            vec![Protocol::Cdp],
            said(&neighbor.remote_device_id),
            None,
            neighbor.remote_ip_address.as_deref(),
        );
        claims.push(Claim {
            local_interface_index: neighbor.local_interface_index,
            remote_port_id: said(&neighbor.remote_port_id),
            remote_platform: owned(said(&neighbor.remote_platform)).or(claim.remote_platform),
            ..claim
        });
    }
    for link in &device.controller_links {
        let claim = Claim::new(
            at,
            link.protocols.clone(),
            said(&link.peer_name),
            said(&link.peer_mac),
            link.peer_ip.as_deref(),
        );
        claims.push(Claim {
            local_port_name: said(&link.port),
            remote_port_id: said(&link.peer_port),
            remote_platform: owned(said(&link.peer_platform)).or(claim.remote_platform),
            peer_device_id: link.peer_device_id.as_deref(),
            reported_by: device.controller_provider.as_deref(),
            ..claim
        });
    }
    claims
}

/// The devices by what each alone answers to. What two answer to names neither.
fn devices_by_key(devices: &[Device]) -> HashMap<Key, usize> {
    let mut found: HashMap<Key, Option<usize>> = HashMap::new();
    for (at, device) in devices.iter().enumerate() {
        for key in keys_of_device(device) {
            found
                .entry(key)
                .and_modify(|known| *known = known.filter(|known| *known == at))
                .or_insert(Some(at));
        }
    }
    found
        .into_iter()
        .filter_map(|(key, device)| Some((key, device?)))
        .collect()
}

/// The groups of claims that share a name, a serial number or a MAC, whoever reports them, in
/// the order they first appear: each group is one neighbour (`groupPeerAliases`).
fn by_neighbor<'c>(claims: impl Iterator<Item = (usize, &'c [Key])>) -> Vec<Vec<usize>> {
    let mut group_of_key: HashMap<&Key, usize> = HashMap::new();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    // A group that was found to be another one, by its number.
    let mut same_as: Vec<usize> = Vec::new();
    let root = |same_as: &[usize], mut group: usize| {
        while same_as.get(group).is_some_and(|next| *next != group) {
            group = same_as.get(group).copied().unwrap_or(group);
        }
        group
    };
    for (claim, aliases) in claims {
        if aliases.is_empty() {
            continue;
        }
        let mut known: Vec<usize> = aliases
            .iter()
            .filter_map(|key| group_of_key.get(key))
            .map(|group| root(&same_as, *group))
            .collect();
        known.sort_unstable();
        known.dedup();
        let into = known.first().copied().unwrap_or_else(|| {
            groups.push(Vec::new());
            same_as.push(same_as.len());
            same_as.len() - 1
        });
        for other in known.into_iter().skip(1) {
            if let Some(same_as) = same_as.get_mut(other) {
                *same_as = into;
            }
            let moved = groups.get_mut(other).map(std::mem::take);
            if let (Some(group), Some(moved)) = (groups.get_mut(into), moved) {
                group.extend(moved);
            }
        }
        if let Some(group) = groups.get_mut(into) {
            group.push(claim);
        }
        for key in aliases {
            group_of_key.insert(key, into);
        }
    }
    for group in &mut groups {
        group.sort_unstable();
    }
    groups.retain(|group| !group.is_empty());
    groups.sort_unstable_by_key(|group| group.first().copied());
    groups
}

/// Every claim with the device of the project it speaks of, when it is one.
///
/// A neighbour that one report names by its address and another by its name only is that device in
/// both: when the reports of one neighbour found exactly one device, all of them mean it
/// (`propagateMatchesAcrossPeerGroups`). A device that finds itself is left out: a cable from a
/// device to itself is none.
fn resolved_claims(devices: &[Device]) -> Vec<Claim<'_>> {
    let by_key = devices_by_key(devices);
    let by_id: HashMap<&str, usize> = devices
        .iter()
        .enumerate()
        .map(|(at, device)| (device.id.as_str(), at))
        .collect();
    let mut claims = Vec::new();
    for mut claim in devices
        .iter()
        .enumerate()
        .flat_map(|(at, device)| claims_of(at, device))
    {
        let mut candidates = claim.candidates();
        claim.matched = claim
            .peer_device_id
            .and_then(|id| by_id.get(id))
            .or_else(|| candidates.iter().find_map(|key| by_key.get(key)))
            .copied();
        if claim.matched == Some(claim.device) || (claim.matched.is_none() && candidates.is_empty())
        {
            continue;
        }
        candidates.retain(|(kind, _)| kind.names_a_neighbor());
        claim.aliases = candidates;
        claims.push(claim);
    }
    let groups = by_neighbor(
        claims
            .iter()
            .enumerate()
            .map(|(at, claim)| (at, claim.aliases.as_slice())),
    );
    for group in groups {
        let mut found: Vec<usize> = group
            .iter()
            .filter_map(|at| claims.get(*at)?.matched)
            .collect();
        found.sort_unstable();
        found.dedup();
        if let [device] = found[..] {
            for at in group {
                if let Some(claim) = claims.get_mut(at) {
                    claim.matched = Some(device);
                }
            }
        }
    }
    claims.retain(|claim| claim.matched != Some(claim.device));
    claims
}

/// The interfaces of the devices, by number, by name, and by the number in their name.
struct Interfaces<'a> {
    by_index: HashMap<(&'a str, i64), &'a Interface>,
    by_name: HashMap<(&'a str, String), &'a Interface>,
    by_port: HashMap<(&'a str, String), &'a Interface>,
}

/// The number of a port, however a switch spells it: `Port 3`, `port3`, `3` and `port 03` are one
/// (`NUMBERED_PORT_PATTERN`).
fn port_number(name: Option<&str>) -> Option<String> {
    let name = key_text(Some(js::slice(name?, 32)))?;
    let rest = name.strip_prefix("port").unwrap_or(&name);
    let digits = rest.strip_prefix(js::is_space).unwrap_or(rest);
    if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
        return None;
    }
    let number = match digits.trim_start_matches('0') {
        "" => "0",
        number => number,
    };
    (number.len() <= 6).then(|| number.to_string())
}

impl<'a> Interfaces<'a> {
    fn of(interfaces: &'a [Interface]) -> Self {
        let mut by_index = HashMap::new();
        let mut by_name = HashMap::new();
        let mut by_port: HashMap<(&str, String), Option<&Interface>> = HashMap::new();
        for interface in interfaces {
            let device = interface.network_device_id.as_str();
            by_index.insert((device, interface.interface_index), interface);
            if let Some(name) = key_text(interface.name.as_deref()) {
                by_name.insert((device, name), interface);
            }
            if let Some(number) = port_number(interface.name.as_deref()) {
                // A number two interfaces have is neither's.
                by_port
                    .entry((device, number))
                    .and_modify(|known| *known = None)
                    .or_insert(Some(interface));
            }
        }
        Self {
            by_index,
            by_name,
            by_port: by_port
                .into_iter()
                .filter_map(|(key, interface)| Some((key, interface?)))
                .collect(),
        }
    }

    /// The interface a port's label names (`interfaceForPortLabel`).
    fn named(&self, device: &str, label: Option<&str>) -> Option<&'a Interface> {
        let name = key_text(label)?;
        self.by_name
            .get(&(device, name))
            .or_else(|| self.by_port.get(&(device, port_number(label)?)))
            .copied()
    }

    /// The interface a device was seen on (`interfaceOfAttachment`).
    fn of_endpoint(&self, seen: &Endpoint) -> Option<&'a Interface> {
        let device = seen.attached_network_device_id.as_deref()?;
        match seen.attached_interface_index {
            Some(index) => self.by_index.get(&(device, index)).copied(),
            None => self.named(device, seen.attached_port_name.as_deref()),
        }
    }
}

/// The label of the port a device was seen on, and the interface it is.
fn port_of_endpoint(
    seen: &Endpoint,
    interfaces: &Interfaces<'_>,
) -> (Option<String>, Option<Port>) {
    let interface = interfaces.of_endpoint(seen);
    let label = owned(said(&seen.attached_port_name))
        .or_else(|| owned(said(&interface?.name)))
        .or_else(|| Some(format!("if{}", seen.attached_interface_index?)));
    (label, interface.map(Port::of))
}

/// The links, each pair of nodes once.
#[derive(Default)]
struct Edges {
    edges: Vec<Edge>,
    by_ends: HashMap<(String, String), usize>,
}

impl Edges {
    fn between(&mut self, one: &str, other: &str) -> Option<&mut Edge> {
        let at = *self.by_ends.get(&ends(one, other))?;
        self.edges.get_mut(at)
    }

    fn add(&mut self, edge: Edge) {
        let ends = ends(&edge.from_node_id, &edge.to_node_id);
        self.by_ends.insert(ends, self.edges.len());
        self.edges.push(edge);
    }
}

/// The two ends of a link, whichever way round it was reported.
fn ends(one: &str, other: &str) -> (String, String) {
    let (first, second) = if one <= other {
        (one, other)
    } else {
        (other, one)
    };
    (first.to_string(), second.to_string())
}

/// Draws what the devices and their controllers say of their neighbours.
fn draw_neighbors(
    edges: &mut Edges,
    devices: &[Device],
    claims: &[Claim<'_>],
    node_of_claim: &HashMap<usize, String>,
    interfaces: &Interfaces<'_>,
) {
    for (at, claim) in claims.iter().enumerate() {
        let Some(device) = devices.get(claim.device) else {
            continue;
        };
        let peer = claim.matched.and_then(|at| devices.get(at));
        let to = peer.map(|peer| &peer.id).or_else(|| node_of_claim.get(&at));
        let Some(to) = to else {
            continue;
        };
        let (here_label, here) = match (claim.local_interface_index, claim.local_port_name) {
            (Some(index), _) => {
                let interface = interfaces.by_index.get(&(device.id.as_str(), index));
                let label = interface
                    .and_then(|interface| owned(said(&interface.name)))
                    .unwrap_or_else(|| format!("if{index}"));
                let port = interface.map(|interface| Port::of(interface));
                let port = Port {
                    interface_index: Some(index),
                    ..port.unwrap_or_default()
                };
                (Some(label), Some(port))
            }
            (None, Some(name)) => {
                let interface = interfaces.named(&device.id, Some(name));
                let label = interface
                    .and_then(|interface| owned(said(&interface.name)))
                    .unwrap_or_else(|| name.to_string());
                (Some(label), interface.map(Port::of))
            }
            (None, None) => (None, None),
        };
        // The port a neighbour names is often the name of one of its interfaces.
        let there = peer
            .and_then(|peer| interfaces.named(&peer.id, claim.remote_port_id))
            .map(Port::of);
        let Some(edge) = edges.between(&device.id, to) else {
            edges.add(Edge {
                from_node_id: device.id.clone(),
                to_node_id: to.clone(),
                from_port: here_label,
                to_port: owned(claim.remote_port_id),
                protocols: claim.protocols.clone(),
                from_interface: here,
                to_interface: there,
                reported_by: owned(claim.reported_by),
                ..Edge::default()
            });
            continue;
        };
        edge.is_also_said_by(&claim.protocols);
        fill(&mut edge.reported_by, claim.reported_by);
        let is_from_here = edge.from_node_id == device.id;
        let (near, near_port, far, far_port) = if is_from_here {
            (
                &mut edge.from_port,
                &mut edge.from_interface,
                &mut edge.to_port,
                &mut edge.to_interface,
            )
        } else {
            (
                &mut edge.to_port,
                &mut edge.to_interface,
                &mut edge.from_port,
                &mut edge.from_interface,
            )
        };
        fill(near, here_label.as_deref());
        fill(far, claim.remote_port_id);
        *near_port = either_port(near_port.take(), here);
        *far_port = either_port(far_port.take(), there);
    }
}

/// Draws the links people drew, and those of the rules. What is measured stands before what
/// somebody typed; the first of two that say which end is above stands.
fn draw_links(edges: &mut Edges, links: &[Link], devices: &HashMap<&str, usize>) {
    for link in links {
        let (from, to) = (link.from_device_id.as_str(), link.to_device_id.as_str());
        if from == to || !devices.contains_key(from) || !devices.contains_key(to) {
            continue;
        }
        let parent = said(&link.parent_device_id).filter(|parent| [from, to].contains(parent));
        let Some(edge) = edges.between(from, to) else {
            edges.add(Edge {
                from_node_id: from.to_string(),
                to_node_id: to.to_string(),
                from_port: link.from_port_name.clone(),
                to_port: link.to_port_name.clone(),
                protocols: vec![Protocol::Manual],
                monitor_state: link.monitor_status,
                name: link.name.clone(),
                parent_node_id: owned(parent),
                ..Edge::default()
            });
            continue;
        };
        edge.is_also_said_by(&[Protocol::Manual]);
        let (near, far) = if edge.from_node_id == from {
            (&mut edge.from_port, &mut edge.to_port)
        } else {
            (&mut edge.to_port, &mut edge.from_port)
        };
        fill(near, link.from_port_name.as_deref());
        fill(far, link.to_port_name.as_deref());
        fill(&mut edge.name, link.name.as_deref());
        edge.monitor_state = edge.monitor_state.or(link.monitor_status);
        fill(&mut edge.parent_node_id, parent);
    }
}

/// How a device is, by its last poll or by the monitor it takes its status from
/// (`deviceStatus`).
fn status_of(device: &Device, now: DateTime<Utc>) -> Status {
    if let Some(status) = device.monitor_status {
        return status;
    }
    if is_monitor_backed(device.monitoring_method.as_deref()) {
        return Status::Unknown;
    }
    let polls = LastPolls {
        is_reachable: device.is_reachable,
        polled_at: device.last_polled_at,
        seen_at: device.last_seen_at,
        interval_in_minutes: device.polling_interval_in_minutes,
    };
    match reachability_by_polls(polls, now) {
        Reachability::Up => Status::Up,
        Reachability::Down => Status::Down,
        Reachability::Pending => Status::Unknown,
    }
}

fn node_of_device(device: &Device, roles: &RoleIndex<'_>, now: DateTime<Utc>) -> Node {
    let role = role_given_or_seen(
        device.device_role.as_deref(),
        Signals {
            sys_descr: device.sys_descr.as_deref(),
            sys_object_id: device.sys_object_id.as_deref(),
            vendor: device.vendor.as_deref(),
            device_model: device.device_model.as_deref(),
            platform: None,
            name: Some(&device.name),
            sys_name: said(&device.sys_name).or(device.hostname.as_deref()),
        },
    );
    let address = js::trim(device.hostname.as_deref().unwrap_or_default());
    Node {
        stamp: roles.stamp(device.device_role.as_deref(), role),
        monitor_not_checked: device.monitor_not_checked.clone(),
        interfaces_up: device.interfaces_up,
        interfaces_down: device.interfaces_down,
        sys_name: device.sys_name.clone(),
        vendor: device.vendor.clone(),
        device_model: device.device_model.clone(),
        mac_address: device.mac_address.as_deref().and_then(normalize_mac),
        ip_address: address
            .parse::<IpAddr>()
            .is_ok()
            .then(|| address.to_string()),
        ..Node::new(
            device.id.clone(),
            device.name.clone(),
            Kind::Device,
            role,
            status_of(device, now),
        )
    }
}

/// The neighbours that are no device of the project, one node each, and the node of each claim
/// that speaks of one (`buildUnmanagedPeerNodes`).
fn add_unmanaged_nodes(
    nodes: &mut Vec<Node>,
    claims: &[Claim<'_>],
    roles: &RoleIndex<'_>,
) -> HashMap<usize, String> {
    let groups = by_neighbor(
        claims
            .iter()
            .enumerate()
            .filter(|(_, claim)| claim.matched.is_none())
            .map(|(at, claim)| (at, claim.aliases.as_slice())),
    );
    let mut node_of_claim = HashMap::new();
    let mut used = HashSet::new();
    for group in groups {
        let reports: Vec<&Claim<'_>> = group.iter().filter_map(|at| claims.get(*at)).collect();
        // A name it gives itself stands before a bare number, whoever reported first.
        let named = reports.iter().find(|claim| claim.advertised_name.is_some());
        let named = named.or(reports.iter().find(|claim| !is_blank(&claim.display_name)));
        let shown = named.and_then(|claim| claim.display_name.clone());
        let platform = reports
            .iter()
            .find_map(|claim| owned(said(&claim.remote_platform)));
        let address = reports
            .iter()
            .filter_map(|claim| claim.remote_ip_address.clone())
            .find(|address| is_ipv4_address(address));
        let id = unused_id(
            format!("unmanaged:{}", name_of_group(&reports, named.copied())),
            &mut used,
        );
        let name = shown.unwrap_or_else(|| "Unknown device".to_string());
        let role = role_of_device(Signals {
            platform: platform.as_deref(),
            name: Some(&name),
            ..Signals::default()
        });
        nodes.push(Node {
            stamp: roles.stamp(None, role),
            device_model: platform,
            ip_address: address,
            ..Node::new(id.clone(), name, Kind::Unmanaged, role, Status::Unknown)
        });
        for at in group {
            node_of_claim.insert(at, id.clone());
        }
    }
    node_of_claim
}

/// What a neighbour's node is known by: where people put it on the map and whether they hid it is
/// kept under this, so it does not depend on who reported first (`canonicalPeerValue`), nor on
/// how a probe writes the name that `named` gives (#17787). A controller gives names as text.
fn name_of_group(reports: &[&Claim<'_>], named: Option<&Claim<'_>>) -> String {
    let mut aliases: Vec<&Key> = reports.iter().flat_map(|claim| &claim.aliases).collect();
    let shown = named.and_then(|claim| claim.advertised_name.or(claim.display_name.as_deref()));
    if let Some((shown, key)) = shown.zip(key_text(shown)) {
        if aliases
            .iter()
            .any(|(kind, name)| *kind == KeyKind::Name && *name == key)
        {
            let is_of_controller = named.is_some_and(|claim| claim.reported_by.is_some());
            return if is_of_controller {
                key
            } else {
                name_in_former_writing(js::trim(shown)).to_lowercase()
            };
        }
    }
    aliases.sort_unstable();
    aliases
        .first()
        .map_or_else(|| "unknown-peer".to_string(), |(_, value)| value.clone())
}

fn unused_id(id: String, used: &mut HashSet<String>) -> String {
    let mut free = id.clone();
    let mut number = 2;
    while used.contains(&free) {
        free = format!("{id}#{number}");
        number += 1;
    }
    used.insert(free.clone());
    free
}

/// Why each device has the links it has: what its neighbours call themselves that nobody knows,
/// and what at its site could have placed it.
fn explain(nodes: &mut [Node], devices: &[Device], claims: &[Claim<'_>]) {
    let site =
        |device: &Device| js::trim(device.site_id.as_deref().unwrap_or_default()).to_string();
    let mut collectors: HashMap<String, usize> = HashMap::new();
    let mut described: HashMap<String, usize> = HashMap::new();
    for device in devices {
        if device.is_endpoint_collection_enabled == Some(true) {
            *collectors.entry(site(device)).or_default() += 1;
        }
        if device.is_described_by_controller == Some(true) {
            *described.entry(site(device)).or_default() += 1;
        }
    }
    let mut reported: HashMap<usize, (usize, Vec<String>)> = HashMap::new();
    for claim in claims {
        let (count, unknown) = reported.entry(claim.device).or_default();
        *count += 1;
        if claim.matched.is_some() {
            continue;
        }
        let called = said(&claim.display_name)
            .or(claim.identifiers.first().map(String::as_str))
            .or(said(&claim.remote_ip_address));
        if let Some(called) = called {
            if !unknown.iter().any(|known| known == called) {
                unknown.push(called.to_string());
            }
        }
    }
    for (at, (node, device)) in nodes.iter_mut().zip(devices).enumerate() {
        let (count, unknown) = reported.remove(&at).unwrap_or_default();
        let site = site(device);
        node.diagnostics = Some(Diagnostics {
            is_neighbor_discovery_enabled: device.is_neighbor_discovery_enabled,
            reported_neighbor_count: count,
            unmatched_neighbor_identifiers: unknown,
            placement: Placement {
                has_mac_address: node_mac(device).is_some(),
                has_address_key: key_text(device.hostname.as_deref())
                    .is_some_and(|address| is_ipv4_address(&address)),
                site_endpoint_collector_count: collectors.get(&site).copied().unwrap_or(0),
                site_controller_device_count: described.get(&site).copied().unwrap_or(0),
            },
        });
    }
}

fn node_mac(device: &Device) -> Option<String> {
    device.mac_address.as_deref().and_then(normalize_mac)
}

/// Whether what a switch or a controller saw is still so (`getSightingWindowMs`).
fn is_current(seen: &Endpoint, now: DateTime<Utc>) -> bool {
    let minutes = if is_blank(&seen.attachment_source) {
        WALK_SIGHTING_MINUTES
    } else {
        CONTROLLER_SIGHTING_MINUTES
    };
    seen.last_seen_at
        .is_some_and(|at| now - at <= Duration::minutes(minutes))
}

/// How a device of the project is recognised among those seen on ports: by its MAC, or by its
/// address at the site of the switch that saw it, as every branch has a `10.0.0.5`.
#[derive(Debug, PartialEq, Eq, Hash)]
enum SeenKey {
    Mac(String),
    Address { site: String, address: String },
}

fn address_key(site: Option<&str>, address: Option<&str>) -> Option<SeenKey> {
    let address = key_text(address).filter(|address| is_ipv4_address(address))?;
    Some(SeenKey::Address {
        site: js::trim(site.unwrap_or_default()).to_string(),
        address,
    })
}

/// The devices by what a switch may see of them (`buildEndpointAdoptionIndex`). What two claim is
/// neither's, nor is a MAC that is one of another device's interfaces.
fn devices_by_sight(devices: &[Device]) -> HashMap<SeenKey, usize> {
    let mut found: HashMap<SeenKey, Option<usize>> = HashMap::new();
    for (at, device) in devices.iter().enumerate() {
        let keys = [
            node_mac(device).map(SeenKey::Mac),
            address_key(device.site_id.as_deref(), device.hostname.as_deref()),
        ];
        for key in keys.into_iter().flatten() {
            found
                .entry(key)
                .and_modify(|known| *known = known.filter(|known| *known == at))
                .or_insert(Some(at));
        }
    }
    for (at, device) in devices.iter().enumerate() {
        for mac in device
            .mac_addresses
            .iter()
            .filter_map(|mac| normalize_mac(mac))
        {
            if let Some(known) = found.get_mut(&SeenKey::Mac(mac)) {
                *known = known.filter(|known| *known == at);
            }
        }
    }
    found
        .into_iter()
        .filter_map(|(key, device)| Some((key, device?)))
        .collect()
}

/// Which of the devices seen on ports are devices of the project, and which sighting draws the
/// cable of each: the latest, a MAC before an address (`planEndpointAdoption`).
struct Adoption {
    /// The device each is, by its place among those seen.
    device_of: HashMap<usize, usize>,
    draws: HashSet<usize>,
}

impl Adoption {
    fn plan(devices: &[Device], seen: &[&Endpoint], now: DateTime<Utc>) -> Self {
        let by_sight = devices_by_sight(devices);
        let mut device_of = HashMap::new();
        let mut best: HashMap<usize, (usize, bool)> = HashMap::new();
        for (at, endpoint) in seen.iter().enumerate() {
            let by_mac = normalize_mac(&endpoint.mac_address)
                .and_then(|mac| by_sight.get(&SeenKey::Mac(mac)));
            // An address is given to another device after a while, a MAC is not.
            let by_address = || {
                let key = address_key(endpoint.site_id.as_deref(), endpoint.ip_address.as_deref())?;
                by_sight.get(&key).filter(|_| is_current(endpoint, now))
            };
            let is_by_mac = by_mac.is_some();
            let Some(device) = by_mac.or_else(by_address).copied() else {
                continue;
            };
            device_of.insert(at, device);
            let is_better = best.get(&device).is_none_or(|(chosen, chosen_by_mac)| {
                let chosen_at = seen.get(*chosen).and_then(|chosen| chosen.last_seen_at);
                match endpoint.last_seen_at.cmp(&chosen_at) {
                    Ordering::Greater => true,
                    Ordering::Less => false,
                    Ordering::Equal => is_by_mac && !chosen_by_mac,
                }
            });
            if is_better {
                best.insert(device, (at, is_by_mac));
            }
        }
        Self {
            device_of,
            draws: best.into_values().map(|(at, _)| at).collect(),
        }
    }
}

/// Whether what a neighbour protocol says of a switch's port and what the switch's own table says
/// name one port (`describesSamePort`).
fn is_same_port(known: (Option<&str>, Option<&Port>), seen: (Option<&str>, Option<&Port>)) -> bool {
    let index = |port: Option<&Port>| port?.interface_index;
    if let (Some(known), Some(seen)) = (index(known.1), index(seen.1)) {
        return known == seen;
    }
    let label = |(label, port): (Option<&str>, Option<&Port>)| {
        key_text(port.and_then(|port| said(&port.interface_name)).or(label))
    };
    let known = label(known);
    known.is_some() && known == label(seen)
}

/// Draws the cable of a device of the project from the switch that saw it
/// (`drawAdoptedEndpoint`).
fn draw_adopted(edges: &mut Edges, node: &mut Node, seen: &Endpoint, interfaces: &Interfaces<'_>) {
    node.learn(seen);
    let Some(switch) = seen.attached_network_device_id.as_deref() else {
        return;
    };
    if switch == node.id {
        return;
    }
    let (label, port) = port_of_endpoint(seen, interfaces);
    let parent = node.hangs_off_its_switch().then_some(switch);
    let source = said(&seen.attachment_source);
    let Some(edge) = edges.between(switch, &node.id) else {
        edges.add(Edge {
            from_node_id: switch.to_string(),
            to_node_id: node.id.clone(),
            from_port: label,
            protocols: vec![Protocol::Fdb],
            from_interface: port,
            parent_node_id: owned(parent),
            learned_by_node_id: Some(switch.to_string()),
            reported_by: owned(source),
            ..Edge::default()
        });
        return;
    };
    edge.is_also_said_by(&[Protocol::Fdb]);
    fill(&mut edge.learned_by_node_id, Some(switch));
    fill(&mut edge.reported_by, source);
    let is_measured = edge
        .protocols
        .iter()
        .any(|protocol| matches!(protocol, Protocol::Lldp | Protocol::Cdp));
    let (known_label, known_port) = if edge.from_node_id == switch {
        (&mut edge.from_port, &mut edge.from_interface)
    } else {
        (&mut edge.to_port, &mut edge.to_interface)
    };
    if !is_measured {
        // The switch's own table stands before the port somebody typed.
        if label.is_some() {
            *known_label = label;
        }
        *known_port = either_port(port, known_port.take());
    } else if is_same_port(
        (known_label.as_deref(), known_port.as_ref()),
        (label.as_deref(), port.as_ref()),
    ) {
        fill(known_label, label.as_deref());
        *known_port = either_port(known_port.take(), port);
    }
    // Two ports that differ: the device was plugged in elsewhere, and one of the two has not
    // caught up. The neighbour protocol's is left whole.
    fill(&mut edge.parent_node_id, parent);
}

/// The neighbours drawn above, by their MAC: a desk phone is a neighbour of its switch and a
/// device on one of its ports (`indexPeerNodesByMac`).
fn neighbors_by_mac(
    nodes: &[Node],
    claims: &[Claim<'_>],
    node_of_claim: &HashMap<usize, String>,
) -> HashMap<String, usize> {
    let at_of: HashMap<&str, usize> = nodes
        .iter()
        .enumerate()
        .map(|(at, node)| (node.id.as_str(), at))
        .collect();
    let mut by_mac = HashMap::new();
    for (claim, id) in node_of_claim {
        let (Some(claim), Some(node)) = (claims.get(*claim), at_of.get(id.as_str())) else {
            continue;
        };
        for (kind, mac) in &claim.aliases {
            if *kind == KeyKind::Mac {
                by_mac.insert(mac.clone(), *node);
            }
        }
    }
    by_mac
}

/// What a discovered device is called: what somebody wrote it is, the name its controller has for
/// it, its address, its MAC - never its maker, which every till of a shop shares
/// (`getDiscoveredDeviceName`).
fn name_of_endpoint(seen: &Endpoint) -> &str {
    [&seen.classification, &seen.hostname, &seen.ip_address]
        .into_iter()
        .map(|text| js::trim(text.as_deref().unwrap_or_default()))
        .find(|text| !text.is_empty())
        .unwrap_or_else(|| match js::trim(&seen.mac_address) {
            "" => &seen.mac_address,
            mac => mac,
        })
}

fn node_of_endpoint(seen: &Endpoint, roles: &RoleIndex<'_>, now: DateTime<Utc>) -> Node {
    let name = name_of_endpoint(seen);
    let role = role_of_endpoint(seen.classification.as_deref(), seen.vendor.as_deref(), name);
    let status = match seen.last_seen_at {
        None => Status::Unknown,
        Some(_) if is_current(seen, now) => Status::Up,
        Some(_) => Status::Down,
    };
    Node {
        stamp: roles.stamp(None, role),
        vendor: seen.vendor.clone(),
        mac_address: Some(seen.mac_address.clone()),
        ip_address: seen.ip_address.clone(),
        classification: seen.classification.clone(),
        vlan_id: seen.vlan_id,
        hostname: seen.hostname.clone(),
        ..Node::new(
            format!("endpoint:{}", seen.id),
            name.to_string(),
            Kind::Endpoint,
            role,
            status,
        )
    }
}

/// Draws the devices seen on ports: the cable of those that are devices of the project, what is
/// known of those that are neighbours drawn already, and a node each for the others, in the order
/// of their MACs.
fn draw_endpoints(
    graph: &mut Graph,
    edges: &mut Edges,
    sources: &Sources,
    interfaces: &Interfaces<'_>,
    neighbors: &HashMap<String, usize>,
    roles: &RoleIndex<'_>,
    now: DateTime<Utc>,
) {
    let device_ids: HashSet<&str> = sources.devices.iter().map(|d| d.id.as_str()).collect();
    let mut seen: Vec<&Endpoint> = sources
        .endpoints
        .iter()
        .filter(|endpoint| {
            endpoint
                .attached_network_device_id
                .as_deref()
                .is_some_and(|id| device_ids.contains(id))
        })
        .collect();
    graph.dropped_endpoint_count = sources.endpoints.len() - seen.len();
    let mac = |endpoint: &Endpoint| {
        normalize_mac(&endpoint.mac_address).unwrap_or_else(|| endpoint.mac_address.clone())
    };
    seen.sort_by_cached_key(|endpoint| (mac(endpoint), endpoint.id.clone()));
    let adoption = Adoption::plan(&sources.devices, &seen, now);
    let mut drawn = 0;
    for (at, endpoint) in seen.into_iter().enumerate() {
        if let Some(device) = adoption.device_of.get(&at) {
            graph.adopted_endpoint_count += 1;
            if adoption.draws.contains(&at) {
                if let Some(node) = graph.nodes.get_mut(*device) {
                    draw_adopted(edges, node, endpoint, interfaces);
                }
            }
            continue;
        }
        if let Some(node) = neighbors
            .get(&mac(endpoint))
            .and_then(|node| graph.nodes.get_mut(*node))
        {
            graph.adopted_endpoint_count += 1;
            node.learn(endpoint);
            // The name its operators gave it, where a phone calls itself by its MAC.
            if let Some(name) = said(&endpoint.hostname).filter(|name| *name != node.name) {
                let called = std::mem::replace(&mut node.name, name.to_string());
                fill(&mut node.sys_name, Some(&called));
            }
            fill(&mut node.vendor, said(&endpoint.vendor));
            continue;
        }
        if drawn >= MAX_ENDPOINT_NODES {
            graph.endpoints_truncated = true;
            continue;
        }
        drawn += 1;
        let node = node_of_endpoint(endpoint, roles, now);
        let (label, port) = port_of_endpoint(endpoint, interfaces);
        let switch = endpoint.attached_network_device_id.clone();
        edges.edges.push(Edge {
            from_node_id: switch.clone().unwrap_or_default(),
            to_node_id: node.id.clone(),
            from_port: label,
            protocols: vec![Protocol::Fdb],
            learned_by_node_id: switch,
            from_interface: port,
            reported_by: endpoint.attachment_source.clone(),
            ..Edge::default()
        });
        graph.nodes.push(node);
    }
}

/// Builds the map (`buildTopology`).
pub(super) fn build(sources: &Sources, now: DateTime<Utc>) -> Graph {
    let devices = &sources.devices;
    let roles = RoleIndex::of(&sources.roles);
    let interfaces = Interfaces::of(&sources.interfaces);
    let mut graph = Graph {
        nodes: devices
            .iter()
            .map(|device| node_of_device(device, &roles, now))
            .collect(),
        ..Graph::default()
    };
    let claims = resolved_claims(devices);
    let node_of_claim = add_unmanaged_nodes(&mut graph.nodes, &claims, &roles);
    let mut edges = Edges::default();
    draw_neighbors(&mut edges, devices, &claims, &node_of_claim, &interfaces);
    let by_id = devices
        .iter()
        .enumerate()
        .map(|(at, device)| (device.id.as_str(), at))
        .collect();
    draw_links(&mut edges, &sources.links, &by_id);
    explain(&mut graph.nodes, devices, &claims);
    let neighbors = neighbors_by_mac(&graph.nodes, &claims, &node_of_claim);
    draw_endpoints(
        &mut graph,
        &mut edges,
        sources,
        &interfaces,
        &neighbors,
        &roles,
        now,
    );
    graph.edges = edges.edges;
    // Last, on the finished map: a switch taken off it changes nobody else's links.
    let all = graph.nodes.len();
    graph
        .nodes
        .retain(|node| !sources.hidden.contains(&node.id));
    graph.suppressed_node_count = all - graph.nodes.len();
    if graph.suppressed_node_count > 0 {
        let shown: HashSet<&str> = graph.nodes.iter().map(|node| node.id.as_str()).collect();
        graph.edges.retain(|edge| {
            shown.contains(edge.from_node_id.as_str()) && shown.contains(edge.to_node_id.as_str())
        });
    }
    graph
}
