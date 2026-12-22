//! Sophos Firewall: SFOS, XG, XGS (`Vendors/Sophos.ts`).
//!
//! Sophos Firewall writes each log as `key=value` pairs: `log_component`, `log_type`,
//! `log_subtype`, `status`, `message`, and the event's own fields, in Central Reporting's
//! layout (`device_serial_id`, `con_name`) or the legacy one (`device_id`, `connectionname`).
//! Its twelve-digit `log_id` ends in the five-digit message ID of Sophos's log guide, stored as
//! `message_id` when the line has none. The pairs are stored as `sophos.<key>`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, has_key_value_pair, rule, FieldCondition as F, SyslogDeviceIdentity,
    SyslogEventRule, SyslogParseContext, SyslogParserId, SyslogVendorExtraction,
    SyslogVendorParser,
};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

static LOG_ID: LazyLock<Option<Regex>> = LazyLock::new(|| compile(r"^[0-9]{7}([0-9]{5})$"));

fn detect(context: &SyslogParseContext<'_>) -> bool {
    has_key_value_pair(context.full_text, "log_component")
        && has_key_value_pair(context.full_text, "log_type")
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let mut fields = context.key_values().to_vec();
    let field = |fields: &[(String, String)], key: &str| -> Option<String> {
        fields
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.clone())
    };
    let log_id = field(&fields, "log_id").unwrap_or_default();
    let message_id = LOG_ID
        .as_ref()
        .and_then(|regex| captures(regex, &log_id))
        .and_then(|found| group(&found, &log_id, 1).map(str::to_string));
    if let Some(message_id) = message_id {
        if field(&fields, "message_id").is_none() {
            fields.push(("message_id".to_string(), message_id));
        }
    }
    let text = field(&fields, "message").unwrap_or_default();
    // Central Reporting's name for the serial number, then the legacy layout's.
    let serial_number = ["device_serial_id", "device_id"]
        .iter()
        .filter_map(|key| field(&fields, key))
        .find(|value| !value.is_empty());
    SyslogVendorExtraction {
        fields,
        text,
        identity: Some(SyslogDeviceIdentity {
            serial_number,
            ..SyslogDeviceIdentity::default()
        }),
        ..SyslogVendorExtraction::default()
    }
}

const TUNNEL: &[(A, &[&str])] = &[
    (A::VpnTunnelName, &["@con_name", "@connectionname"]),
    (A::PeerAddress, &["@dst_ip", "@remoteip"]),
    (A::ProtocolName, &["ipsec"]),
];
const GATEWAY: &[(A, &[&str])] = &[(A::GatewayName, &["@gw_name", "@gatewayname"])];
const WHO: &[(A, &[&str])] = &[
    (A::UserName, &["@user_name", "@user"]),
    (A::ClientAddress, &["@src_ip"]),
];
const INTERFACE: &[(A, &[&str])] = &[(A::InterfaceName, &["$1", "@interface"])];
const GATEWAY_IN_TEXT: &[(A, &[&str])] = &[(A::GatewayName, &["@gatewayname", "$1"])];
const ROLE_1: &[(A, &[&str])] = &[(A::HaRole, &["$1"])];
const SD_WAN: (&str, F) = ("log_type", F::Is("SD-WAN"));
const HEALTH_CHECK: (&str, F) = ("log_subtype", F::Is("Health check"));
const ROUTE_CHANGE: (&str, F) = ("log_subtype", F::Is("Route change"));
const HA: (&str, F) = ("log_component", F::Is("HA"));

/// Which logs are which events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // IPsec tunnels: messages 17801 (established) and 17802 (terminated).
    rule(
        T::VpnTunnelUp,
        &[
            ("log_component", F::Is("IPSec")),
            ("status", F::OneOf(&["Established", "Establish"])),
        ],
        None,
        TUNNEL,
    ),
    rule(
        T::VpnTunnelDown,
        &[
            ("log_component", F::Is("IPSec")),
            ("status", F::OneOf(&["Terminated", "Terminate"])),
        ],
        None,
        TUNNEL,
    ),
    rule(
        T::VpnTunnelUp,
        &[("message_id", F::Is("17801"))],
        None,
        TUNNEL,
    ),
    rule(
        T::VpnTunnelDown,
        &[("message_id", F::Is("17802"))],
        None,
        TUNNEL,
    ),
    // Interfaces, 17813 and 17820: "Interface Port2 is Down", "Primary link Port5 is Up".
    rule(
        T::InterfaceDown,
        &[("log_component", F::Is("Interface"))],
        Some(r"(?i)^(?:Interface|Primary link|Backup link) (\S{1,64}) is down(?-u:\b)"),
        INTERFACE,
    ),
    rule(
        T::InterfaceUp,
        &[("log_component", F::Is("Interface"))],
        Some(r"(?i)^(?:Interface|Primary link|Backup link) (\S{1,64}) is up(?-u:\b)"),
        INTERFACE,
    ),
    // WAN gateways, 17814: "Gateway DHCP_Port2_GW is Down". JavaScript's `.` is anything but
    // a line terminator.
    rule(
        T::GatewayDown,
        &[("log_component", F::Is("Gateway"))],
        Some(r"(?i)^Gateway ([^\n\r\x{2028}\x{2029}]{1,128}?) is down(?-u:\b)"),
        GATEWAY_IN_TEXT,
    ),
    rule(
        T::GatewayUp,
        &[("log_component", F::Is("Gateway"))],
        Some(r"(?i)^Gateway ([^\n\r\x{2028}\x{2029}]{1,128}?) is up(?-u:\b)"),
        GATEWAY_IN_TEXT,
    ),
    // High availability, in the words of SFOS 19 and later, then by message ID.
    rule(
        T::HaStateChange,
        &[HA],
        Some(r"(?i)becomes (standalone|auxiliary|primary) at appliance start ?up"),
        ROLE_1,
    ),
    rule(
        T::HaFailover,
        &[HA],
        Some(r"(?i)becomes (primary)(?-u:\b)"),
        ROLE_1,
    ),
    rule(
        T::HaStateChange,
        &[HA],
        Some(r"(?i)becomes (standalone|auxiliary)(?-u:\b)"),
        ROLE_1,
    ),
    rule(
        T::HaStateChange,
        &[HA],
        Some(r"(?i)goes in fault(?-u:\b)"),
        &[(A::HaRole, &["fault"])],
    ),
    rule(
        T::HaFailover,
        &[("message_id", F::Is("60015"))],
        None,
        &[(A::HaRole, &["primary"])],
    ),
    rule(
        T::HaStateChange,
        &[("message_id", F::OneOf(&["60012", "60016"]))],
        None,
        &[(A::HaRole, &["standalone"])],
    ),
    rule(
        T::HaStateChange,
        &[("message_id", F::OneOf(&["60013", "60017"]))],
        None,
        &[(A::HaRole, &["fault"])],
    ),
    rule(
        T::HaStateChange,
        &[("message_id", F::OneOf(&["60014", "60018"]))],
        None,
        &[(A::HaRole, &["auxiliary"])],
    ),
    rule(
        T::HaStateChange,
        &[("message_id", F::Is("60019"))],
        None,
        &[(A::HaRole, &["primary"])],
    ),
    // SD-WAN, by message ID, then by the health check's status.
    rule(
        T::SdwanSlaNotMet,
        &[SD_WAN, ("message_id", F::Is("19024"))],
        None,
        GATEWAY,
    ),
    rule(
        T::SdwanSlaMet,
        &[SD_WAN, ("message_id", F::Is("19023"))],
        None,
        GATEWAY,
    ),
    rule(
        T::GatewayDown,
        &[SD_WAN, ("message_id", F::Is("19022"))],
        None,
        GATEWAY,
    ),
    rule(
        T::GatewayUp,
        &[SD_WAN, ("message_id", F::Is("19021"))],
        None,
        GATEWAY,
    ),
    rule(
        T::SdwanSlaNotMet,
        &[SD_WAN, HEALTH_CHECK, ("status", F::Is("SLA not met"))],
        None,
        GATEWAY,
    ),
    rule(
        T::SdwanSlaMet,
        &[SD_WAN, HEALTH_CHECK, ("status", F::Is("SLA met"))],
        None,
        GATEWAY,
    ),
    rule(
        T::GatewayDown,
        &[SD_WAN, HEALTH_CHECK, ("status", F::Is("Unavailable"))],
        None,
        GATEWAY,
    ),
    rule(
        T::GatewayUp,
        &[SD_WAN, HEALTH_CHECK, ("status", F::Is("Available"))],
        None,
        GATEWAY,
    ),
    rule(
        T::WanFailover,
        &[SD_WAN, ROUTE_CHANGE],
        Some(r"(?i)route changed from \S{1,128} to (\S{1,128})"),
        &[(A::GatewayName, &["$1"])],
    ),
    rule(T::WanFailover, &[SD_WAN, ROUTE_CHANGE], None, &[]),
    // Remote Ethernet Devices the firewall manages: 18014 and 18015.
    rule(
        T::DeviceOnline,
        &[
            ("log_component", F::Is("RED")),
            ("status", F::Is("Connected")),
        ],
        None,
        &[],
    ),
    rule(
        T::DeviceOffline,
        &[
            ("log_component", F::Is("RED")),
            ("status", F::Is("Disconnected")),
        ],
        None,
        &[],
    ),
    // Signing in: 17701 and its siblings, one pair per way of signing in.
    rule(
        T::AuthLoginFailed,
        &[
            ("log_subtype", F::Is("Authentication")),
            ("status", F::Is("Failed")),
        ],
        None,
        WHO,
    ),
    rule(
        T::AuthLoginSuccess,
        &[
            ("log_subtype", F::Is("Authentication")),
            ("status", F::Is("Successful")),
        ],
        Some(r"(?i)logged in successfully"),
        WHO,
    ),
    // What an administrator changed, from the web console or the CLI.
    rule(
        T::DeviceConfigChange,
        &[
            ("log_subtype", F::Is("Admin")),
            ("status", F::Is("Successful")),
        ],
        None,
        WHO,
    ),
];

/// Sophos Firewall's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::SophosFirewall,
    vendor: "Sophos",
    product: "Sophos Firewall (SFOS, XG, XGS)",
    format: "key=value",
    attribute_prefix: "sophos",
    vendor_keywords: &["sophos"],
    detect,
    detect_for_known_vendor: None,
    extract,
    rules: RULES,
};
