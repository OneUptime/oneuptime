//! The log attributes a network event is stored with (`NetworkEventAttribute.ts`).
//!
//! OpenTelemetry's names are used where it has one (`event.name`, `network.interface.name`,
//! `network.peer.address`, `network.protocol.name`, `user.name`, `client.address`,
//! `hw.name`); the rest follow their style. They are the same for every vendor: that is the
//! point of them.
//!
//! `event.domain` is `network` on every event of this vocabulary, so a search for network
//! events does not also find the events applications send over OpenTelemetry under
//! `event.name` (Kubernetes events carry `event.domain` = `k8s` the same way).
//!
//! These keys are stored in customers' logs and in the filters and group-by lists of their
//! monitors: never rename one.

/// One of a network event's attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkEventAttribute {
    /// `network` on every network event.
    Domain,
    /// What happened: a [`crate::NetworkEventType`], or a project's own name.
    Name,
    /// The device's own words for it, without its header and field names.
    Message,
    /// `problem`, `recovery` or `info` ([`crate::NetworkEventKind`]). A project's own event
    /// that gives itself none of the three is `info`.
    Kind,
    /// `interface`, `vpn`, `ha`, ... ([`crate::NetworkEventCategory`]). Built-in events only.
    Category,
    /// Which device, in words: its name in OneUptime, else the name it gives itself, else its
    /// address. On every network event, so one can be told from another's - and grouped by -
    /// whether or not the device has been added to OneUptime.
    Device,
    /// The interface it happened to.
    InterfaceName,
    /// The routing neighbour it happened to.
    PeerAddress,
    /// The routing protocol.
    ProtocolName,
    /// The site-to-site tunnel it happened to.
    VpnTunnelName,
    /// The WAN gateway it happened to.
    GatewayName,
    /// The fan, power supply or sensor it happened to.
    HardwareName,
    /// The role a high-availability member has.
    HaRole,
    /// A cluster, stack or MLAG member, as its peers name it.
    HaPeer,
    /// Who did it.
    UserName,
    /// From where.
    ClientAddress,
    /// The Wi-Fi client's MAC address.
    ClientMac,
    /// The Wi-Fi network.
    WifiSsid,
}

impl NetworkEventAttribute {
    /// The attribute's key in a log.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Domain => "event.domain",
            Self::Name => "event.name",
            Self::Message => "event.message",
            Self::Kind => "event.kind",
            Self::Category => "event.category",
            Self::Device => "event.device",
            Self::InterfaceName => "network.interface.name",
            Self::PeerAddress => "network.peer.address",
            Self::ProtocolName => "network.protocol.name",
            Self::VpnTunnelName => "vpn.tunnel.name",
            Self::GatewayName => "network.gateway.name",
            Self::HardwareName => "hw.name",
            Self::HaRole => "ha.role",
            Self::HaPeer => "ha.peer",
            Self::UserName => "user.name",
            Self::ClientAddress => "client.address",
            Self::ClientMac => "client.mac",
            Self::WifiSsid => "wifi.ssid",
        }
    }

    /// Every attribute, in the order Node's enum lists them.
    pub const ALL: [Self; 18] = [
        Self::Domain,
        Self::Name,
        Self::Message,
        Self::Kind,
        Self::Category,
        Self::Device,
        Self::InterfaceName,
        Self::PeerAddress,
        Self::ProtocolName,
        Self::VpnTunnelName,
        Self::GatewayName,
        Self::HardwareName,
        Self::HaRole,
        Self::HaPeer,
        Self::UserName,
        Self::ClientAddress,
        Self::ClientMac,
        Self::WifiSsid,
    ];
}

/// `event.domain` on every network event.
pub const NETWORK_EVENT_DOMAIN: &str = "network";

/// Longest value kept for the event's message, in UTF-16 code units as Node counted them.
pub const MAX_NETWORK_EVENT_MESSAGE_LENGTH: usize = 1024;

/// Longest value kept for what an event is about (an interface, a tunnel, a user), in UTF-16
/// code units as Node counted them.
pub const MAX_NETWORK_EVENT_SUBJECT_LENGTH: usize = 256;
