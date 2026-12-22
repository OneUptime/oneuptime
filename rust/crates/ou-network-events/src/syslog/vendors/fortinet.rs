//! Fortinet FortiGate, FortiOS (`Vendors/Fortinet.ts`).
//!
//! FortiOS writes each log as `key=value` pairs: `logid`, `type`, `subtype`, then the event's
//! own fields. The ten-digit `logid` names the event: its last six digits are the message ID of
//! FortiOS's Log Message Reference. The pairs are stored as `fortigate.<key>`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    has_key_value_pair, rule, FieldCondition as F, SyslogDeviceIdentity, SyslogEventRule,
    SyslogParseContext, SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};

const TUNNEL_STATUS: F = F::Matches(r"^[0-9]{4}037138$");
const INTERFACE_STATUS: F = F::Matches(r"^[0-9]{4}0200(?:90|99)$");

fn detect(context: &SyslogParseContext<'_>) -> bool {
    has_key_value_pair(context.full_text, "logid")
        && has_key_value_pair(context.full_text, "type")
        && has_key_value_pair(context.full_text, "subtype")
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let fields = context.key_values().to_vec();
    let text = ["msg", "logdesc"]
        .iter()
        .filter_map(|key| context.key_value(key))
        .find(|value| !value.is_empty())
        .unwrap_or("")
        .to_string();
    SyslogVendorExtraction {
        identity: Some(SyslogDeviceIdentity {
            hostname: context.key_value("devname").map(str::to_string),
            serial_number: context.key_value("devid").map(str::to_string),
            ..SyslogDeviceIdentity::default()
        }),
        fields,
        text,
        ..SyslogVendorExtraction::default()
    }
}

const TUNNEL: &[(A, &[&str])] = &[
    (A::VpnTunnelName, &["@vpntunnel"]),
    (A::PeerAddress, &["@remip"]),
    (A::ProtocolName, &["ipsec"]),
];
// JavaScript's `.` is anything but a line terminator.
const INTERFACE_IN_TEXT: &str =
    r"(?i)^(?:[^\n\r\x{2028}\x{2029}]{0,200}?(?-u:\b)interface ([^\s,.]{1,64}))?";
const INTERFACE: &[(A, &[&str])] = &[(A::InterfaceName, &["@intf", "$1"])];
const ADMIN: &[(A, &[&str])] = &[(A::UserName, &["@user"]), (A::ClientAddress, &["@srcip"])];
const UNIT: &[(A, &[&str])] = &[(A::HardwareName, &["@unit"])];
const MEMBER: &[(A, &[&str])] = &[(A::HaPeer, &["@sn"])];
const SDWAN: (&str, F) = ("subtype", F::Is("sdwan"));
const GATEWAY: &[(A, &[&str])] = &[(A::GatewayName, &["@interface", "@member"])];
const SLA: &[(A, &[&str])] = &[(A::GatewayName, &["@interface", "@healthcheck", "@member"])];

/// Which logs are which events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // 37138, "IPsec connection status changed": action tunnel-up / tunnel-down.
    rule(
        T::VpnTunnelDown,
        &[("logid", TUNNEL_STATUS), ("action", F::Is("tunnel-down"))],
        None,
        TUNNEL,
    ),
    rule(
        T::VpnTunnelUp,
        &[("logid", TUNNEL_STATUS), ("action", F::Is("tunnel-up"))],
        None,
        TUNNEL,
    ),
    // 20090 "Interface link status changed", 20099 "Interface status changed".
    rule(
        T::InterfaceDown,
        &[("logid", INTERFACE_STATUS), ("status", F::Is("down"))],
        Some(INTERFACE_IN_TEXT),
        INTERFACE,
    ),
    rule(
        T::InterfaceUp,
        &[("logid", INTERFACE_STATUS), ("status", F::Is("up"))],
        Some(INTERFACE_IN_TEXT),
        INTERFACE,
    ),
    // 32001 "Admin login successful", 32002 "Admin login failed".
    rule(
        T::AuthLoginFailed,
        &[("logid", F::Matches(r"^[0-9]{4}032002$"))],
        None,
        ADMIN,
    ),
    rule(
        T::AuthLoginSuccess,
        &[("logid", F::Matches(r"^[0-9]{4}032001$"))],
        None,
        ADMIN,
    ),
    // 32138 "Device rebooted", 32009 "FortiGate started".
    rule(
        T::DeviceReboot,
        &[("logid", F::Matches(r"^[0-9]{4}032(?:138|009)$"))],
        None,
        &[],
    ),
    // 32102 "Configuration changed".
    rule(
        T::DeviceConfigChange,
        &[("logid", F::Matches(r"^[0-9]{4}032102$"))],
        None,
        &[(A::UserName, &["@user"])],
    ),
    // 22105 "Power supply failed", 22104 "Power supply restored".
    rule(
        T::HardwarePowerSupplyFailed,
        &[("logid", F::Matches(r"^[0-9]{4}022105$"))],
        None,
        UNIT,
    ),
    rule(
        T::HardwarePowerSupplyOk,
        &[("logid", F::Matches(r"^[0-9]{4}022104$"))],
        None,
        UNIT,
    ),
    // 22108 "Fan anomaly", 22151 "Fan normal".
    rule(
        T::HardwareFanFailed,
        &[("logid", F::Matches(r"^[0-9]{4}022108$"))],
        None,
        &[],
    ),
    rule(
        T::HardwareFanOk,
        &[("logid", F::Matches(r"^[0-9]{4}022151$"))],
        None,
        &[],
    ),
    // High availability: 35016 failover success, 37892 member state moved, 37893 member dead,
    // 37894 member joined.
    rule(
        T::HaFailover,
        &[("logid", F::Matches(r"^[0-9]{4}035016$"))],
        None,
        &[],
    ),
    rule(
        T::HaStateChange,
        &[("logid", F::Matches(r"^[0-9]{4}037892$"))],
        None,
        &[(A::HaRole, &["@ha_role", "@vcluster_state"])],
    ),
    rule(
        T::HaPeerDown,
        &[("logid", F::Matches(r"^[0-9]{4}037893$"))],
        None,
        MEMBER,
    ),
    rule(
        T::HaPeerUp,
        &[("logid", F::Matches(r"^[0-9]{4}037894$"))],
        None,
        MEMBER,
    ),
    // SD-WAN: a member link and its SLA.
    rule(
        T::GatewayDown,
        &[SDWAN],
        Some(r"(?i)^Member link is unreachable(?-u:\b)"),
        GATEWAY,
    ),
    rule(
        T::GatewayUp,
        &[SDWAN],
        Some(r"(?i)^Member link is available(?-u:\b)"),
        GATEWAY,
    ),
    rule(
        T::SdwanSlaNotMet,
        &[SDWAN],
        Some(r"(?i)(?-u:\b)Member out-of-sla(?-u:\b)|(?-u:\b)SLA failed(?-u:\b)"),
        SLA,
    ),
    rule(
        T::SdwanSlaMet,
        &[SDWAN],
        Some(r"(?i)(?-u:\b)Member in sla(?-u:\b)"),
        SLA,
    ),
];

/// FortiGate's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::FortinetFortiGate,
    vendor: "Fortinet",
    product: "FortiGate (FortiOS)",
    format: "key=value",
    attribute_prefix: "fortigate",
    vendor_keywords: &["fortinet", "fortigate"],
    detect,
    detect_for_known_vendor: None,
    extract,
    rules: RULES,
};
