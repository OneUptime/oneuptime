//! Cisco IOS, IOS XE, NX-OS and ASA (`Vendors/Cisco.ts`).
//!
//! Every Cisco system message carries the same mark, wherever its header puts it:
//!
//! ```text
//! %FACILITY-SEVERITY-MNEMONIC: Message-text
//! %LINK-3-UPDOWN: Interface GigabitEthernet0/1, changed state to down
//! %ASA-1-104001: (Secondary) Switching to ACTIVE - Service card in other unit has failed.
//! ```
//!
//! The facility names the part of the system, the severity is the syslog one (0 to 7), and the
//! mnemonic names the message - on an ASA it is the six-digit message number. Some platforms
//! put a sub-facility between facility and severity (`%LINEPROTO-SP-5-UPDOWN`). The message
//! texts are the ones Cisco's System Message Guides list for each mnemonic. The header before
//! the mark varies with the device's `logging` and `service timestamps` settings, so nothing
//! here depends on it. The fields are stored as `cisco.facility`, `cisco.severity` and
//! `cisco.mnemonic`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, FieldCondition as F, SyslogEventRule, SyslogParseContext,
    SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::js_trim;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

static SYSTEM_MESSAGE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"%([A-Z][A-Z0-9_]{1,40})(?:-([A-Z][A-Z0-9_]{0,20}))?-([0-7])-([A-Z0-9_]{2,60}): ?")
});

struct SystemMessage<'t> {
    facility: &'t str,
    severity: &'t str,
    mnemonic: &'t str,
    text: &'t str,
}

fn read_system_message(text: &str) -> Option<SystemMessage<'_>> {
    let regex = SYSTEM_MESSAGE.as_ref()?;
    let found = captures(regex, text)?;
    let end = found.get_match()?.end();
    Some(SystemMessage {
        facility: group(&found, text, 1)?,
        severity: group(&found, text, 3)?,
        mnemonic: group(&found, text, 4)?,
        text: js_trim(text.get(end..).unwrap_or("")),
    })
}

fn detect(context: &SyslogParseContext<'_>) -> bool {
    context.text.contains('%')
        && SYSTEM_MESSAGE
            .as_ref()
            .is_some_and(|regex| regex.is_match(context.text))
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let Some(message) = read_system_message(context.text) else {
        return SyslogVendorExtraction::default();
    };
    SyslogVendorExtraction {
        fields: vec![
            ("facility".to_string(), message.facility.to_string()),
            ("severity".to_string(), message.severity.to_string()),
            ("mnemonic".to_string(), message.mnemonic.to_string()),
        ],
        text: message.text.to_string(),
        severity: message.severity.parse().ok(),
        ..SyslogVendorExtraction::default()
    }
}

const LINK: F = F::OneOf(&["LINK", "LINEPROTO"]);
const CONFIG: F = F::OneOf(&["CONFIG_I", "VSHD_SYSLOG_CONFIG_I"]);
const OSPF: F = F::OneOf(&["OSPF", "OSPFV3"]);
const BGP: F = F::OneOf(&["BGP", "BGP_SESSION"]);
const HSRP: F = F::OneOf(&["HSRP", "STANDBY"]);
const SEC_LOGIN_USER: &str = r"\[user: ([^\]]{0,64})\] \[Source: ([^\]]{0,64})\]";
const USER_AND_CLIENT: &[(A, &[&str])] = &[(A::UserName, &["$1"]), (A::ClientAddress, &["$2"])];
const INTERFACE_1: &[(A, &[&str])] = &[(A::InterfaceName, &["$1"])];

/// Which messages are which events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // %LINK-3-UPDOWN and %LINK-5-CHANGED are the physical layer, %LINEPROTO-5-UPDOWN the line
    // protocol; an ASA writes the latter as 411001 (up) and 411002 (down); NX-OS writes
    // %ETHPORT-5-IF_DOWN_<reason> and %ETHPORT-5-IF_UP.
    rule(
        T::InterfaceDown,
        &[("facility", LINK)],
        Some(
            r"(?i)^(?:Line protocol on )?Interface ([^\s,]{1,64}), changed state to (?:administratively )?down(?-u:\b)",
        ),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceUp,
        &[("facility", LINK)],
        Some(r"(?i)^(?:Line protocol on )?Interface ([^\s,]{1,64}), changed state to up(?-u:\b)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceDown,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("411002"))],
        Some(r"(?i)^Line protocol on Interface ([^\s,]{1,64}), changed state to down(?-u:\b)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceUp,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("411001"))],
        Some(r"(?i)^Line protocol on Interface ([^\s,]{1,64}), changed state to up(?-u:\b)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceDown,
        &[
            ("facility", F::Is("ETHPORT")),
            ("mnemonic", F::Matches("^IF_DOWN")),
        ],
        Some(r"(?i)^Interface ([^\s,]{1,64}) is down(?-u:\b)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceUp,
        &[("facility", F::Is("ETHPORT")), ("mnemonic", F::Is("IF_UP"))],
        Some(r"(?i)^Interface ([^\s,]{1,64}) is up(?-u:\b)"),
        INTERFACE_1,
    ),
    // %PM-4-ERR_DISABLE: bpduguard error detected on Gi0/1, putting Gi0/1 in err-disable state
    rule(
        T::InterfaceErrorDisabled,
        &[
            ("facility", F::Is("PM")),
            ("mnemonic", F::Is("ERR_DISABLE")),
        ],
        Some(r"(?i)error detected on ([^\s,]{1,64}),"),
        INTERFACE_1,
    ),
    // %SYS-5-RESTART: System restarted --   and   %SYS-5-RELOAD: Reload requested by ...
    rule(
        T::DeviceReboot,
        &[
            ("facility", F::Is("SYS")),
            ("mnemonic", F::OneOf(&["RESTART", "RELOAD"])),
        ],
        None,
        &[],
    ),
    // %SYS-5-CONFIG_I: Configured from console by admin on vty0 (10.1.1.1)
    rule(
        T::DeviceConfigChange,
        &[("mnemonic", CONFIG)],
        Some(
            r"^Configured from \S{1,64} by (\S{1,64})(?: on (?:\S{1,64} \(([^)\s]{1,64})\)|([0-9a-fA-F.:]{3,45})@\S{1,32}))?",
        ),
        &[(A::UserName, &["$1"]), (A::ClientAddress, &["$2", "$3"])],
    ),
    rule(T::DeviceConfigChange, &[("mnemonic", CONFIG)], None, &[]),
    // %OSPF-5-ADJCHG: Process 1, Nbr 10.0.0.2 on Gi0/0 from FULL to DOWN, Neighbor Down: Dead timer expired
    rule(
        T::RoutingNeighborDown,
        &[("facility", OSPF), ("mnemonic", F::Is("ADJCHG"))],
        Some(r"(?-u:\b)Nbr (\S{1,64}) on (\S{1,64}) from \S{1,32} to DOWN(?-u:\b)"),
        &[
            (A::PeerAddress, &["$1"]),
            (A::InterfaceName, &["$2"]),
            (A::ProtocolName, &["ospf"]),
        ],
    ),
    rule(
        T::RoutingNeighborUp,
        &[("facility", OSPF), ("mnemonic", F::Is("ADJCHG"))],
        Some(r"(?-u:\b)Nbr (\S{1,64}) on (\S{1,64}) from \S{1,32} to FULL(?-u:\b)"),
        &[
            (A::PeerAddress, &["$1"]),
            (A::InterfaceName, &["$2"]),
            (A::ProtocolName, &["ospf"]),
        ],
    ),
    // %BGP-5-ADJCHANGE: neighbor 10.0.0.2 Down BGP Notification sent
    rule(
        T::RoutingNeighborDown,
        &[("facility", BGP), ("mnemonic", F::Is("ADJCHANGE"))],
        Some(r"^neighbor (\S{1,64})(?: \S{1,32}){0,6}? Down(?-u:\b)"),
        &[(A::PeerAddress, &["$1"]), (A::ProtocolName, &["bgp"])],
    ),
    rule(
        T::RoutingNeighborUp,
        &[("facility", BGP), ("mnemonic", F::Is("ADJCHANGE"))],
        Some(r"^neighbor (\S{1,64})(?: \S{1,32}){0,6}? Up(?-u:\b)"),
        &[(A::PeerAddress, &["$1"]), (A::ProtocolName, &["bgp"])],
    ),
    // %DUAL-5-NBRCHANGE: EIGRP-IPv4 1: Neighbor 10.0.0.2 (Gi0/0) is down: holding time expired
    rule(
        T::RoutingNeighborDown,
        &[
            ("facility", F::Is("DUAL")),
            ("mnemonic", F::Is("NBRCHANGE")),
        ],
        Some(r"(?-u:\b)Neighbor (\S{1,64}) \(([^)\s]{1,64})\) is down(?-u:\b)"),
        &[
            (A::PeerAddress, &["$1"]),
            (A::InterfaceName, &["$2"]),
            (A::ProtocolName, &["eigrp"]),
        ],
    ),
    rule(
        T::RoutingNeighborUp,
        &[
            ("facility", F::Is("DUAL")),
            ("mnemonic", F::Is("NBRCHANGE")),
        ],
        Some(r"(?-u:\b)Neighbor (\S{1,64}) \(([^)\s]{1,64})\) is up(?-u:\b)"),
        &[
            (A::PeerAddress, &["$1"]),
            (A::InterfaceName, &["$2"]),
            (A::ProtocolName, &["eigrp"]),
        ],
    ),
    // %SEC_LOGIN-4-LOGIN_FAILED: Login failed [user: admin] [Source: 10.1.1.1] [localport: 22] ...
    rule(
        T::AuthLoginFailed,
        &[
            ("facility", F::Is("SEC_LOGIN")),
            ("mnemonic", F::Is("LOGIN_FAILED")),
        ],
        Some(SEC_LOGIN_USER),
        USER_AND_CLIENT,
    ),
    rule(
        T::AuthLoginSuccess,
        &[
            ("facility", F::Is("SEC_LOGIN")),
            ("mnemonic", F::Is("LOGIN_SUCCESS")),
        ],
        Some(SEC_LOGIN_USER),
        USER_AND_CLIENT,
    ),
    // %ASA-6-605004: Login denied from 10.1.1.1/4135 to inside:10.1.1.2/ssh for user "admin"
    rule(
        T::AuthLoginFailed,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("605004"))],
        Some(r#"^Login denied from ([^/\s]{1,64})/\S{1,16} to \S{1,128} for user "([^"]{0,64})""#),
        &[(A::UserName, &["$2"]), (A::ClientAddress, &["$1"])],
    ),
    rule(
        T::AuthLoginSuccess,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("605005"))],
        Some(
            r#"^Login permitted from ([^/\s]{1,64})/\S{1,16} to \S{1,128} for user "([^"]{0,64})""#,
        ),
        &[(A::UserName, &["$2"]), (A::ClientAddress, &["$1"])],
    ),
    // %HSRP-5-STATECHANGE: Vlan10 Grp 1 state Standby -> Active
    rule(
        T::HaFailover,
        &[("facility", HSRP), ("mnemonic", F::Is("STATECHANGE"))],
        Some(r"^(\S{1,64}) Grp [0-9]{1,5} state \S{1,32} -> (Active)(?-u:\b)"),
        &[(A::HaRole, &["$2"]), (A::InterfaceName, &["$1"])],
    ),
    rule(
        T::HaStateChange,
        &[("facility", HSRP), ("mnemonic", F::Is("STATECHANGE"))],
        Some(r"^(\S{1,64}) Grp [0-9]{1,5} state \S{1,32} -> (\S{1,32})"),
        &[(A::HaRole, &["$2"]), (A::InterfaceName, &["$1"])],
    ),
    rule(
        T::HaFailover,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("104001"))],
        None,
        &[(A::HaRole, &["active"])],
    ),
    rule(
        T::HaStateChange,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("104002"))],
        None,
        &[(A::HaRole, &["standby"])],
    ),
    // %STACKMGR-4-SWITCH_REMOVED: Switch 2 has been REMOVED from the stack
    rule(
        T::HaPeerDown,
        &[
            ("facility", F::Is("STACKMGR")),
            ("mnemonic", F::Is("SWITCH_REMOVED")),
        ],
        Some(r"^(Switch [0-9]{1,3})(?-u:\b)"),
        &[(A::HaPeer, &["$1"])],
    ),
    rule(
        T::HaPeerUp,
        &[
            ("facility", F::Is("STACKMGR")),
            ("mnemonic", F::Is("SWITCH_ADDED")),
        ],
        Some(r"^(Switch [0-9]{1,3})(?-u:\b)"),
        &[(A::HaPeer, &["$1"])],
    ),
    // %CRYPTO-5-SESSION_STATUS: Crypto tunnel is DOWN. Peer 203.0.113.2:500 Id: 203.0.113.2
    rule(
        T::VpnTunnelDown,
        &[
            ("facility", F::Is("CRYPTO")),
            ("mnemonic", F::Is("SESSION_STATUS")),
        ],
        Some(r"^Crypto tunnel is DOWN\.\s{1,4}Peer ([0-9a-fA-F.:]{3,45}?)(?::[0-9]{1,5})?\s"),
        &[
            (A::VpnTunnelName, &["$1"]),
            (A::PeerAddress, &["$1"]),
            (A::ProtocolName, &["ipsec"]),
        ],
    ),
    rule(
        T::VpnTunnelUp,
        &[
            ("facility", F::Is("CRYPTO")),
            ("mnemonic", F::Is("SESSION_STATUS")),
        ],
        Some(r"^Crypto tunnel is UP\.\s{1,4}Peer ([0-9a-fA-F.:]{3,45}?)(?::[0-9]{1,5})?\s"),
        &[
            (A::VpnTunnelName, &["$1"]),
            (A::PeerAddress, &["$1"]),
            (A::ProtocolName, &["ipsec"]),
        ],
    ),
    // %ASA-5-713259: Group = HQ, IP = 203.0.113.2, Session is being torn down. Reason: ...
    rule(
        T::VpnTunnelDown,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("713259"))],
        Some(r"^Group = ([^,]{1,128}),"),
        &[(A::VpnTunnelName, &["$1"]), (A::ProtocolName, &["ipsec"])],
    ),
    // %ASA-5-713120: Group = HQ, IP = 203.0.113.2, PHASE 2 COMPLETED (msgid=...)
    rule(
        T::VpnTunnelUp,
        &[("facility", F::Is("ASA")), ("mnemonic", F::Is("713120"))],
        Some(r"^Group = ([^,]{1,128}),"),
        &[(A::VpnTunnelName, &["$1"]), (A::ProtocolName, &["ipsec"])],
    ),
    // %SPANTREE-2-LOOPGUARD_BLOCK: Loop guard blocking port Gi0/1 on VLAN0001.
    rule(
        T::LoopDetected,
        &[
            ("facility", F::Is("SPANTREE")),
            ("mnemonic", F::Is("LOOPGUARD_BLOCK")),
        ],
        Some(r"(?i)(?-u:\b)port (\S{1,64}) on(?-u:\b)"),
        INTERFACE_1,
    ),
    // %SPANTREE-5-TOPOTRAP: Topology Change Trap for vlan 10
    rule(
        T::StpTopologyChange,
        &[
            ("facility", F::Is("SPANTREE")),
            ("mnemonic", F::Is("TOPOTRAP")),
        ],
        None,
        &[],
    ),
    // %ILPOWER-3-CONTROLLER_PORT_ERR: Controller port error, Interface Gi1/0/1: Power Controller reports ...
    rule(
        T::PoeFault,
        &[
            ("facility", F::Is("ILPOWER")),
            ("mnemonic", F::Is("CONTROLLER_PORT_ERR")),
        ],
        Some(r"(?-u:\b)Interface ([^\s:,]{1,64})"),
        INTERFACE_1,
    ),
    rule(
        T::HardwareFanFailed,
        &[(
            "mnemonic",
            F::Matches(
                r"FAN[A-Za-z0-9_]{0,20}(?:BAD|FAIL|FAULT)|(?:BAD|FAIL|FAULT)[A-Za-z0-9_]{0,20}FAN",
            ),
        )],
        None,
        &[],
    ),
    rule(
        T::HardwareFanOk,
        &[(
            "mnemonic",
            F::Matches(r"FAN[A-Za-z0-9_]{0,20}(?:GOOD|OK)(?-u:\b)|FAN_OK"),
        )],
        None,
        &[],
    ),
    rule(
        T::HardwarePowerSupplyFailed,
        &[
            ("facility", F::IsNot("ILPOWER")),
            (
                "mnemonic",
                F::Matches(
                    r"(?:POWERSUPPLY|POWER_SUPPLY|PSU|^PS|_PS_?)[A-Za-z0-9_]{0,20}(?:BAD|FAIL|FAULT)",
                ),
            ),
        ],
        None,
        &[],
    ),
    rule(
        T::HardwarePowerSupplyOk,
        &[
            ("facility", F::IsNot("ILPOWER")),
            (
                "mnemonic",
                F::Matches(
                    r"(?:POWERSUPPLY|POWER_SUPPLY|PSU|^PS|_PS_?)[A-Za-z0-9_]{0,20}(?:GOOD|OK)(?-u:\b)",
                ),
            ),
        ],
        None,
        &[],
    ),
];

/// Cisco's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::Cisco,
    vendor: "Cisco",
    product: "IOS, IOS XE, NX-OS, ASA",
    format: "%FACILITY-SEVERITY-MNEMONIC",
    attribute_prefix: "cisco",
    vendor_keywords: &["cisco"],
    detect,
    detect_for_known_vendor: None,
    extract,
    rules: RULES,
};
