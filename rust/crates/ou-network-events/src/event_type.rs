//! The built-in network events (`NetworkEventType.ts`).
//!
//! The list is short on purpose: it holds what a network operator acts on, not every line a
//! device can write. A value here is stored in customers' logs and in the filters of their
//! monitors, so never rename one; add a new one instead. The words people read for each (its
//! title and its sentence) are the Dashboard's, where they are translated
//! (`Components/NetworkEvents/NetworkEventCopy.ts`).

use crate::attribute::NetworkEventAttribute;

/// What happened on the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkEventType {
    /// `interface.down`
    InterfaceDown,
    /// `interface.up`
    InterfaceUp,
    /// `interface.error_disabled`
    InterfaceErrorDisabled,
    /// `device.reboot`
    DeviceReboot,
    /// `device.config_change`
    DeviceConfigChange,
    /// `device.offline`: a device a controller manages, as its controller sees it.
    DeviceOffline,
    /// `device.online`
    DeviceOnline,
    /// `ha.failover`
    HaFailover,
    /// `ha.state_change`
    HaStateChange,
    /// `ha.peer_down`
    HaPeerDown,
    /// `ha.peer_up`
    HaPeerUp,
    /// `vpn.tunnel_down`
    VpnTunnelDown,
    /// `vpn.tunnel_up`
    VpnTunnelUp,
    /// `routing.neighbor_down`: BGP, OSPF, EIGRP, IS-IS.
    RoutingNeighborDown,
    /// `routing.neighbor_up`
    RoutingNeighborUp,
    /// `gateway.down`
    GatewayDown,
    /// `gateway.up`
    GatewayUp,
    /// `wan.failover`
    WanFailover,
    /// `sdwan.sla_not_met`
    SdwanSlaNotMet,
    /// `sdwan.sla_met`
    SdwanSlaMet,
    /// `hardware.fan_failed`
    HardwareFanFailed,
    /// `hardware.fan_ok`
    HardwareFanOk,
    /// `hardware.power_supply_failed`
    HardwarePowerSupplyFailed,
    /// `hardware.power_supply_ok`
    HardwarePowerSupplyOk,
    /// `hardware.temperature_high`
    HardwareTemperatureHigh,
    /// `loop.detected`
    LoopDetected,
    /// `stp.topology_change`
    StpTopologyChange,
    /// `poe.fault`
    PoeFault,
    /// `auth.login_failed`
    AuthLoginFailed,
    /// `auth.login_success`
    AuthLoginSuccess,
    /// `wireless.client_connected`
    WirelessClientConnected,
    /// `wireless.client_disconnected`
    WirelessClientDisconnected,
}

impl NetworkEventType {
    /// The event's name, as logs store it in `event.name`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InterfaceDown => "interface.down",
            Self::InterfaceUp => "interface.up",
            Self::InterfaceErrorDisabled => "interface.error_disabled",
            Self::DeviceReboot => "device.reboot",
            Self::DeviceConfigChange => "device.config_change",
            Self::DeviceOffline => "device.offline",
            Self::DeviceOnline => "device.online",
            Self::HaFailover => "ha.failover",
            Self::HaStateChange => "ha.state_change",
            Self::HaPeerDown => "ha.peer_down",
            Self::HaPeerUp => "ha.peer_up",
            Self::VpnTunnelDown => "vpn.tunnel_down",
            Self::VpnTunnelUp => "vpn.tunnel_up",
            Self::RoutingNeighborDown => "routing.neighbor_down",
            Self::RoutingNeighborUp => "routing.neighbor_up",
            Self::GatewayDown => "gateway.down",
            Self::GatewayUp => "gateway.up",
            Self::WanFailover => "wan.failover",
            Self::SdwanSlaNotMet => "sdwan.sla_not_met",
            Self::SdwanSlaMet => "sdwan.sla_met",
            Self::HardwareFanFailed => "hardware.fan_failed",
            Self::HardwareFanOk => "hardware.fan_ok",
            Self::HardwarePowerSupplyFailed => "hardware.power_supply_failed",
            Self::HardwarePowerSupplyOk => "hardware.power_supply_ok",
            Self::HardwareTemperatureHigh => "hardware.temperature_high",
            Self::LoopDetected => "loop.detected",
            Self::StpTopologyChange => "stp.topology_change",
            Self::PoeFault => "poe.fault",
            Self::AuthLoginFailed => "auth.login_failed",
            Self::AuthLoginSuccess => "auth.login_success",
            Self::WirelessClientConnected => "wireless.client_connected",
            Self::WirelessClientDisconnected => "wireless.client_disconnected",
        }
    }

    /// The built-in event of this name, or `None` for any other name.
    pub fn from_name(name: &str) -> Option<Self> {
        NetworkEventDefinition::of(name).map(|definition| definition.event_type)
    }

    /// The event's definition: its kind, its category and what it is about.
    pub fn definition(self) -> &'static NetworkEventDefinition {
        // Every type has its definition: `every_type_is_defined_once` holds the list to it.
        NETWORK_EVENT_DEFINITIONS
            .iter()
            .find(|definition| definition.event_type == self)
            .unwrap_or(&NETWORK_EVENT_DEFINITIONS[0])
    }

    /// How the event reads.
    pub fn kind(self) -> NetworkEventKind {
        self.definition().kind
    }
}

/// How an event reads to someone scanning a list: something went wrong, something came back,
/// or something simply happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkEventKind {
    /// `problem`
    Problem,
    /// `recovery`
    Recovery,
    /// `info`
    Info,
}

impl NetworkEventKind {
    /// The kind as logs store it in `event.kind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Problem => "problem",
            Self::Recovery => "recovery",
            Self::Info => "info",
        }
    }

    /// The kind of this name, if it is one of the three.
    pub fn from_name(name: &str) -> Option<Self> {
        [Self::Problem, Self::Recovery, Self::Info]
            .into_iter()
            .find(|kind| kind.as_str() == name)
    }
}

/// What part of the network an event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkEventCategory {
    /// `interface`
    Interface,
    /// `device`
    Device,
    /// `ha`
    HighAvailability,
    /// `vpn`
    Vpn,
    /// `routing`
    Routing,
    /// `wan`
    Wan,
    /// `hardware`
    Hardware,
    /// `switching`
    Switching,
    /// `security`
    Security,
    /// `wireless`
    Wireless,
}

impl NetworkEventCategory {
    /// The category as logs store it in `event.category`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interface => "interface",
            Self::Device => "device",
            Self::HighAvailability => "ha",
            Self::Vpn => "vpn",
            Self::Routing => "routing",
            Self::Wan => "wan",
            Self::Hardware => "hardware",
            Self::Switching => "switching",
            Self::Security => "security",
            Self::Wireless => "wireless",
        }
    }
}

/// A built-in event: its kind, its category, what it is about and what ends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NetworkEventDefinition {
    /// The event.
    pub event_type: NetworkEventType,
    /// What part of the network it is about.
    pub category: NetworkEventCategory,
    /// How it reads.
    pub kind: NetworkEventKind,
    /// The attribute that names what the event is about - the interface, the tunnel, the
    /// neighbour - when the type has one. A monitor that groups by it raises one alert per
    /// interface, tunnel or neighbour.
    pub subject_attribute: Option<NetworkEventAttribute>,
    /// The event that says a problem is over, for the types that have one.
    pub cleared_by: Option<NetworkEventType>,
}

impl NetworkEventDefinition {
    /// The definition of a built-in event, or `None` for any other name.
    pub fn of(name: &str) -> Option<&'static Self> {
        NETWORK_EVENT_DEFINITIONS
            .iter()
            .find(|definition| definition.event_type.as_str() == name)
    }
}

const fn definition(
    event_type: NetworkEventType,
    category: NetworkEventCategory,
    kind: NetworkEventKind,
    subject_attribute: Option<NetworkEventAttribute>,
    cleared_by: Option<NetworkEventType>,
) -> NetworkEventDefinition {
    NetworkEventDefinition {
        event_type,
        category,
        kind,
        subject_attribute,
        cleared_by,
    }
}

use NetworkEventAttribute as A;
use NetworkEventCategory as C;
use NetworkEventKind as K;
use NetworkEventType as T;

/// Every built-in event, in Node's order (`NETWORK_EVENT_DEFINITIONS`).
pub const NETWORK_EVENT_DEFINITIONS: [NetworkEventDefinition; 32] = [
    definition(
        T::InterfaceDown,
        C::Interface,
        K::Problem,
        Some(A::InterfaceName),
        Some(T::InterfaceUp),
    ),
    definition(
        T::InterfaceUp,
        C::Interface,
        K::Recovery,
        Some(A::InterfaceName),
        None,
    ),
    definition(
        T::InterfaceErrorDisabled,
        C::Interface,
        K::Problem,
        Some(A::InterfaceName),
        None,
    ),
    definition(T::DeviceReboot, C::Device, K::Problem, None, None),
    definition(
        T::DeviceConfigChange,
        C::Device,
        K::Info,
        Some(A::UserName),
        None,
    ),
    definition(
        T::DeviceOffline,
        C::Device,
        K::Problem,
        None,
        Some(T::DeviceOnline),
    ),
    definition(T::DeviceOnline, C::Device, K::Recovery, None, None),
    definition(
        T::HaFailover,
        C::HighAvailability,
        K::Problem,
        Some(A::HaRole),
        None,
    ),
    definition(
        T::HaStateChange,
        C::HighAvailability,
        K::Info,
        Some(A::HaRole),
        None,
    ),
    definition(
        T::HaPeerDown,
        C::HighAvailability,
        K::Problem,
        Some(A::HaPeer),
        Some(T::HaPeerUp),
    ),
    definition(
        T::HaPeerUp,
        C::HighAvailability,
        K::Recovery,
        Some(A::HaPeer),
        None,
    ),
    definition(
        T::VpnTunnelDown,
        C::Vpn,
        K::Problem,
        Some(A::VpnTunnelName),
        Some(T::VpnTunnelUp),
    ),
    definition(
        T::VpnTunnelUp,
        C::Vpn,
        K::Recovery,
        Some(A::VpnTunnelName),
        None,
    ),
    definition(
        T::RoutingNeighborDown,
        C::Routing,
        K::Problem,
        Some(A::PeerAddress),
        Some(T::RoutingNeighborUp),
    ),
    definition(
        T::RoutingNeighborUp,
        C::Routing,
        K::Recovery,
        Some(A::PeerAddress),
        None,
    ),
    definition(
        T::GatewayDown,
        C::Wan,
        K::Problem,
        Some(A::GatewayName),
        Some(T::GatewayUp),
    ),
    definition(
        T::GatewayUp,
        C::Wan,
        K::Recovery,
        Some(A::GatewayName),
        None,
    ),
    definition(
        T::WanFailover,
        C::Wan,
        K::Problem,
        Some(A::GatewayName),
        None,
    ),
    definition(
        T::SdwanSlaNotMet,
        C::Wan,
        K::Problem,
        Some(A::GatewayName),
        Some(T::SdwanSlaMet),
    ),
    definition(
        T::SdwanSlaMet,
        C::Wan,
        K::Recovery,
        Some(A::GatewayName),
        None,
    ),
    definition(
        T::HardwareFanFailed,
        C::Hardware,
        K::Problem,
        Some(A::HardwareName),
        Some(T::HardwareFanOk),
    ),
    definition(
        T::HardwareFanOk,
        C::Hardware,
        K::Recovery,
        Some(A::HardwareName),
        None,
    ),
    definition(
        T::HardwarePowerSupplyFailed,
        C::Hardware,
        K::Problem,
        Some(A::HardwareName),
        Some(T::HardwarePowerSupplyOk),
    ),
    definition(
        T::HardwarePowerSupplyOk,
        C::Hardware,
        K::Recovery,
        Some(A::HardwareName),
        None,
    ),
    definition(
        T::HardwareTemperatureHigh,
        C::Hardware,
        K::Problem,
        None,
        None,
    ),
    definition(
        T::LoopDetected,
        C::Switching,
        K::Problem,
        Some(A::InterfaceName),
        None,
    ),
    definition(T::StpTopologyChange, C::Switching, K::Info, None, None),
    definition(
        T::PoeFault,
        C::Switching,
        K::Problem,
        Some(A::InterfaceName),
        None,
    ),
    definition(
        T::AuthLoginFailed,
        C::Security,
        K::Problem,
        Some(A::UserName),
        None,
    ),
    definition(
        T::AuthLoginSuccess,
        C::Security,
        K::Info,
        Some(A::UserName),
        None,
    ),
    definition(
        T::WirelessClientConnected,
        C::Wireless,
        K::Info,
        Some(A::ClientMac),
        None,
    ),
    definition(
        T::WirelessClientDisconnected,
        C::Wireless,
        K::Info,
        Some(A::ClientMac),
        None,
    ),
];

/// The longest name an event may have.
pub const MAX_NETWORK_EVENT_NAME_LENGTH: usize = 64;

/// Whether a text can be an event's name at all - a built-in one, or one a project gives its
/// own events in a log pipeline: lower-case words joined by dots, underscores or hyphens
/// (`ups.on_battery`), 64 characters at most (Node's `EVENT_NAME`,
/// `^[a-z][a-z0-9]*(?:[._-][a-z0-9]+)*$`).
pub fn is_valid_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_NETWORK_EVENT_NAME_LENGTH {
        return false;
    }
    let bytes = name.as_bytes();
    if !bytes[0].is_ascii_lowercase() {
        return false;
    }
    let mut after_separator = false;
    for &byte in &bytes[1..] {
        match byte {
            b'a'..=b'z' | b'0'..=b'9' => after_separator = false,
            b'.' | b'_' | b'-' if !after_separator => after_separator = true,
            _ => return false,
        }
    }
    !after_separator
}

/// How an event reads: a built-in event's own kind; a project's own event is something that
/// happened, neither a problem nor a recovery, since nothing here knows what it means.
pub fn kind_of(name: &str) -> NetworkEventKind {
    NetworkEventDefinition::of(name).map_or(NetworkEventKind::Info, |definition| definition.kind)
}

/// The built-in events of a kind, in the list's order.
pub fn by_kind(kind: NetworkEventKind) -> Vec<&'static NetworkEventDefinition> {
    NETWORK_EVENT_DEFINITIONS
        .iter()
        .filter(|definition| definition.kind == kind)
        .collect()
}

/// The problem a recovery event ends, if it ends one.
pub fn cleared_problem(name: &str) -> Option<NetworkEventType> {
    if name.is_empty() {
        return None;
    }
    NETWORK_EVENT_DEFINITIONS
        .iter()
        .find(|definition| definition.cleared_by.map(NetworkEventType::as_str) == Some(name))
        .map(|definition| definition.event_type)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn the_vocabulary_is_exactly_these_names_never_renamed() {
        let names: Vec<&str> = NETWORK_EVENT_DEFINITIONS
            .iter()
            .map(|definition| definition.event_type.as_str())
            .collect();
        assert_eq!(
            names,
            vec![
                "interface.down",
                "interface.up",
                "interface.error_disabled",
                "device.reboot",
                "device.config_change",
                "device.offline",
                "device.online",
                "ha.failover",
                "ha.state_change",
                "ha.peer_down",
                "ha.peer_up",
                "vpn.tunnel_down",
                "vpn.tunnel_up",
                "routing.neighbor_down",
                "routing.neighbor_up",
                "gateway.down",
                "gateway.up",
                "wan.failover",
                "sdwan.sla_not_met",
                "sdwan.sla_met",
                "hardware.fan_failed",
                "hardware.fan_ok",
                "hardware.power_supply_failed",
                "hardware.power_supply_ok",
                "hardware.temperature_high",
                "loop.detected",
                "stp.topology_change",
                "poe.fault",
                "auth.login_failed",
                "auth.login_success",
                "wireless.client_connected",
                "wireless.client_disconnected",
            ]
        );
    }

    #[test]
    fn every_type_is_defined_once_and_finds_its_definition() {
        let mut seen = HashSet::new();
        for definition in NETWORK_EVENT_DEFINITIONS {
            assert!(
                seen.insert(definition.event_type),
                "{:?}",
                definition.event_type
            );
            assert_eq!(definition.event_type.definition(), &definition);
            assert_eq!(
                NetworkEventType::from_name(definition.event_type.as_str()),
                Some(definition.event_type)
            );
            assert!(is_valid_name(definition.event_type.as_str()));
        }
        for name in [
            "interface.down",
            "ha.failover",
            "device.reboot",
            "vpn.tunnel_down",
        ] {
            assert!(NetworkEventDefinition::of(name).is_some(), "{name}");
        }
        assert_eq!(NetworkEventType::from_name("ups.on_battery"), None);
        assert_eq!(NetworkEventType::from_name("Interface.Down"), None);
    }

    #[test]
    fn files_every_event_under_a_category_and_uses_every_category() {
        let used: HashSet<&str> = NETWORK_EVENT_DEFINITIONS
            .iter()
            .map(|definition| definition.category.as_str())
            .collect();
        let all: HashSet<&str> = [
            "interface",
            "device",
            "ha",
            "vpn",
            "routing",
            "wan",
            "hardware",
            "switching",
            "security",
            "wireless",
        ]
        .into_iter()
        .collect();
        assert_eq!(used, all);
    }

    #[test]
    fn a_problem_is_ended_only_by_a_recovery_about_the_same_thing() {
        let mut ended = HashSet::new();
        for definition in NETWORK_EVENT_DEFINITIONS {
            let Some(recovery) = definition.cleared_by else {
                continue;
            };
            assert_eq!(definition.kind, NetworkEventKind::Problem);
            assert_eq!(recovery.kind(), NetworkEventKind::Recovery);
            assert_eq!(
                recovery.definition().subject_attribute,
                definition.subject_attribute
            );
            assert!(ended.insert(recovery), "{recovery:?} ends two problems");
            assert_eq!(
                cleared_problem(recovery.as_str()),
                Some(definition.event_type)
            );
        }
        // Every recovery ends exactly one problem.
        let recoveries: HashSet<NetworkEventType> = by_kind(NetworkEventKind::Recovery)
            .into_iter()
            .map(|definition| definition.event_type)
            .collect();
        assert_eq!(recoveries, ended);
        for name in ["", "interface.down", "ups.on_battery", "device.reboot"] {
            assert_eq!(cleared_problem(name), None, "{name}");
        }
    }

    #[test]
    fn names_the_subject_of_each_event_that_has_one() {
        use NetworkEventAttribute as A;
        let subject = |event: NetworkEventType| event.definition().subject_attribute;
        assert_eq!(
            subject(NetworkEventType::InterfaceDown),
            Some(A::InterfaceName)
        );
        assert_eq!(
            subject(NetworkEventType::VpnTunnelDown),
            Some(A::VpnTunnelName)
        );
        assert_eq!(
            subject(NetworkEventType::RoutingNeighborDown),
            Some(A::PeerAddress)
        );
        assert_eq!(subject(NetworkEventType::HaPeerDown), Some(A::HaPeer));
        assert_eq!(
            subject(NetworkEventType::AuthLoginFailed),
            Some(A::UserName)
        );
        assert_eq!(
            subject(NetworkEventType::WirelessClientConnected),
            Some(A::ClientMac)
        );
        assert_eq!(subject(NetworkEventType::DeviceReboot), None);
        assert_eq!(subject(NetworkEventType::StpTopologyChange), None);
        // An event's own keys are never its subject.
        for definition in NETWORK_EVENT_DEFINITIONS {
            assert!(!matches!(
                definition.subject_attribute,
                Some(A::Domain | A::Name | A::Message | A::Kind | A::Category | A::Device)
            ));
        }
    }

    #[test]
    fn the_attribute_keys_are_stored_data_never_renamed() {
        let keys: Vec<&str> = NetworkEventAttribute::ALL.iter().map(|a| a.key()).collect();
        assert_eq!(
            keys,
            vec![
                "event.domain",
                "event.name",
                "event.message",
                "event.kind",
                "event.category",
                "event.device",
                "network.interface.name",
                "network.peer.address",
                "network.protocol.name",
                "vpn.tunnel.name",
                "network.gateway.name",
                "hw.name",
                "ha.role",
                "ha.peer",
                "user.name",
                "client.address",
                "client.mac",
                "wifi.ssid",
            ]
        );
    }

    #[test]
    fn accepts_the_names_a_project_may_give_its_own_events() {
        let longest = "x".repeat(MAX_NETWORK_EVENT_NAME_LENGTH);
        for name in [
            "ups.on_battery",
            "door.opened",
            "a",
            "a1.b2",
            "printer.toner-low",
            &longest,
        ] {
            assert!(is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn refuses_what_could_not_be_a_name() {
        let too_long = "x".repeat(MAX_NETWORK_EVENT_NAME_LENGTH + 1);
        for name in [
            "",
            " ",
            "Interface.Down",
            "interface down",
            "interface..down",
            ".down",
            "down.",
            "1up",
            "ups.on battery",
            "ups/on",
            "ups.é",
            "<script>",
            "a._b",
            &too_long,
        ] {
            assert!(!is_valid_name(name), "{name}");
        }
    }

    #[test]
    fn reads_a_projects_own_event_as_something_that_happened() {
        assert_eq!(kind_of("interface.down"), NetworkEventKind::Problem);
        assert_eq!(kind_of("interface.up"), NetworkEventKind::Recovery);
        assert_eq!(kind_of("ups.on_battery"), NetworkEventKind::Info);
        assert_eq!(kind_of(""), NetworkEventKind::Info);
        assert_eq!(
            NetworkEventKind::from_name("problem"),
            Some(NetworkEventKind::Problem)
        );
        assert_eq!(NetworkEventKind::from_name("Problem"), None);
    }
}
