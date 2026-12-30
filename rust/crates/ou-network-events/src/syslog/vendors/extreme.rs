//! Extreme Networks: ExtremeXOS (Switch Engine) and VOSS (Fabric Engine) (`Vendors/Extreme.ts`).
//!
//! ExtremeXOS marks each message `<Severity:Component.Condition>`, after an optional component
//! tag: `<Info:vlan.msgs.portLinkStateUp> Port 1:12 link UP at speed 1 Gbps and full-duplex`.
//! VOSS writes `[time] event-code VRF module SEVERITY text`. The fields are stored under
//! `extreme.`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, FieldCondition as F, SyslogEventRule, SyslogParseContext,
    SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::{js_len, js_trim};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

static EXOS_SEVERITY: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"<(Crit|Erro|Warn|Noti|Info|Summ|Verb|Data)(?::([A-Za-z][A-Za-z0-9_.]{0,80}))?> ?")
});
// How far into the content the severity may start, in UTF-16 units: after a component tag.
const MAX_EXOS_SEVERITY_OFFSET: usize = 64;

fn exos_severity(level: &str) -> Option<u8> {
    match level {
        "Crit" => Some(2),
        "Erro" => Some(3),
        "Warn" => Some(4),
        "Noti" => Some(5),
        "Info" => Some(6),
        "Summ" | "Verb" | "Data" => Some(7),
        _ => None,
    }
}

fn detect_exos(context: &SyslogParseContext<'_>) -> bool {
    let text = context.text;
    if !text.contains('<') {
        return false;
    }
    EXOS_SEVERITY
        .as_ref()
        .and_then(|regex| regex.find(text))
        .and_then(|found| text.get(..found.start()))
        .is_some_and(|before| js_len(before) <= MAX_EXOS_SEVERITY_OFFSET)
}

fn extract_exos(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let text = context.text;
    let Some(found) = EXOS_SEVERITY
        .as_ref()
        .and_then(|regex| captures(regex, text))
    else {
        return SyslogVendorExtraction::default();
    };
    let (Some(severity), Some(end)) = (group(&found, text, 1), found.get_match().map(|m| m.end()))
    else {
        return SyslogVendorExtraction::default();
    };
    let event = group(&found, text, 2).unwrap_or("");
    let mut fields = vec![("severity".to_string(), severity.to_string())];
    if !event.is_empty() {
        fields.push(("event".to_string(), event.to_string()));
    }
    // The component is the condition's first part, else the program the header names.
    let first_part = event.split('.').next().unwrap_or("");
    let component = js_trim(if first_part.is_empty() {
        context.app_name.unwrap_or("")
    } else {
        first_part
    });
    if !component.is_empty() {
        fields.push(("component".to_string(), component.to_string()));
    }
    SyslogVendorExtraction {
        fields,
        text: js_trim(text.get(end..).unwrap_or("")).to_string(),
        severity: exos_severity(severity),
        ..SyslogVendorExtraction::default()
    }
}

const INTERFACE_1: &[(A, &[&str])] = &[(A::InterfaceName, &["$1"])];
const SIGN_IN: &[(A, &[&str])] = &[
    (A::UserName, &["$1"]),
    (A::ClientAddress, &["$3"]),
    (A::ProtocolName, &["$2"]),
];
const OSPF: &[(A, &[&str])] = &[(A::PeerAddress, &["$1"]), (A::ProtocolName, &["ospf"])];
const PEER: &[(A, &[&str])] = &[(A::HaPeer, &["$1"])];

/// ExtremeXOS's events, in Node's order: the first that matches wins.
pub const EXOS_RULES: &[SyslogEventRule] = &[
    // vlan.msgs.portLinkStateDown: "Port %port% link %downWithReason%"
    rule(
        T::InterfaceDown,
        &[],
        Some(r"(?i)^Port (\S{1,64}) link down(?-u:\b)"),
        INTERFACE_1,
    ),
    // vlan.msgs.portLinkStateUp: "Port %port% link UP at speed %speed% and %duplex%"
    rule(
        T::InterfaceUp,
        &[],
        Some(r"(?i)^Port (\S{1,64}) link up(?-u:\b)"),
        INTERFACE_1,
    ),
    // AAA.authFail: "Login failed for user %name% through %source%"
    rule(
        T::AuthLoginFailed,
        &[],
        Some(r"^Login failed for user (\S{1,64}) through (\S{1,32})(?: \(([^)\s]{1,64})\))?"),
        SIGN_IN,
    ),
    // AAA.authPass: "Login passed for user %name% through %source%"
    rule(
        T::AuthLoginSuccess,
        &[],
        Some(r"^Login passed for user (\S{1,64}) through (\S{1,32})(?: \(([^)\s]{1,64})\))?"),
        SIGN_IN,
    ),
    // EPM.reboot: "Rebooting with reason %reason%"; EPM.UnexpctRebootDtect.
    rule(
        T::DeviceReboot,
        &[],
        Some(r"^Rebooting with reason(?-u:\b)|^Booting after System Failure(?-u:\b)"),
        &[],
    ),
    // HAL.Sys.FanTrayFail: "Fan tray %fanTray% has failed"
    rule(
        T::HardwareFanFailed,
        &[],
        Some(r"^(Fan tray [0-9]{1,3}) has failed(?-u:\b)"),
        &[(A::HardwareName, &["$1"])],
    ),
    // HAL.Sys.TempWarning and HAL.Sys.TempCritical.
    rule(
        T::HardwareTemperatureHigh,
        &[],
        Some(r"(?-u:\b)Chassis air intake temperature(?-u:\b)"),
        &[],
    ),
    // ELRP.DsblPortLoopDtect: "Disabling port %port%. %durationMsg%"
    rule(
        T::LoopDetected,
        &[("component", F::Is("ELRP"))],
        Some(r"^Disabling port ([0-9:]{1,16})\."),
        INTERFACE_1,
    ),
    // ospf.neighbor.ChgState: "Changing the state of neighbor rtid %rtid% ipa %ip% to state = %state% %reason%."
    rule(
        T::RoutingNeighborDown,
        &[],
        Some(
            r"^Changing the state of neighbor rtid \S{1,64} ipa (\S{1,64}) to state = DOWN(?-u:\b)",
        ),
        OSPF,
    ),
    rule(
        T::RoutingNeighborUp,
        &[],
        Some(
            r"^Changing the state of neighbor rtid \S{1,64} ipa (\S{1,64}) to state = FULL(?-u:\b)",
        ),
        OSPF,
    ),
    // VSM.RmtMLAGPeerDown: "Peer %vrid%:%peer%:: Peer is down"
    rule(
        T::HaPeerDown,
        &[],
        Some(r"^Peer (\S{1,128}?):: Peer is down(?-u:\b)"),
        PEER,
    ),
    // VSM.RmtMLAGPeerUp: "Peer %vrid%:%peer%:: Peer is active"
    rule(
        T::HaPeerUp,
        &[],
        Some(r"^Peer (\S{1,128}?):: Peer is active(?-u:\b)"),
        PEER,
    ),
    // POE.port_fault: "Port %slotPort% has encountered a fault condition"
    rule(
        T::PoeFault,
        &[],
        Some(r"^Port (\S{1,64}) has encountered a fault condition(?-u:\b)"),
        INTERFACE_1,
    ),
];

/// ExtremeXOS's parser.
pub const EXOS: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::ExtremeExos,
    vendor: "Extreme Networks",
    product: "ExtremeXOS, Switch Engine",
    format: "<Severity:Component.Condition>",
    attribute_prefix: "extreme",
    vendor_keywords: &["extreme"],
    detect: detect_exos,
    detect_for_known_vendor: None,
    extract: extract_exos,
    rules: EXOS_RULES,
};

static VOSS_LINE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(
        r"(?:(?-u:\b)(CP[0-9]|IO[0-9]|SF[0-9]) )?\[[0-9]{2}/[0-9]{2}/[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2}(?:\.[0-9]{1,3})?(?::[A-Za-z]{2,5})?\] (0x[0-9a-fA-F]{8}) [0-9a-fA-F]{8}(?:\.[0-9]{1,6})? (?:(?:DYNAMIC|PERSISTENT) (?:SET|CLEAR) )?(\S{1,64}) ([A-Za-z][A-Za-z0-9_-]{0,31}) (INFO|WARNING|ERROR|FATAL|DEBUG|NOTICE|CRITICAL|ALERT|EMERGENCY) ",
    )
});

fn voss_severity(level: &str) -> Option<u8> {
    match level {
        "EMERGENCY" | "FATAL" => Some(0),
        "ALERT" => Some(1),
        "CRITICAL" => Some(2),
        "ERROR" => Some(3),
        "WARNING" => Some(4),
        "NOTICE" => Some(5),
        "INFO" => Some(6),
        "DEBUG" => Some(7),
        _ => None,
    }
}

fn detect_voss(context: &SyslogParseContext<'_>) -> bool {
    context.text.contains("] 0x")
        && VOSS_LINE
            .as_ref()
            .is_some_and(|regex| regex.is_match(context.text))
}

fn extract_voss(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let text = context.text;
    let Some(found) = VOSS_LINE.as_ref().and_then(|regex| captures(regex, text)) else {
        return SyslogVendorExtraction::default();
    };
    let (Some(code), Some(vrf), Some(module), Some(severity), Some(end)) = (
        group(&found, text, 2),
        group(&found, text, 3),
        group(&found, text, 4),
        group(&found, text, 5),
        found.get_match().map(|m| m.end()),
    ) else {
        return SyslogVendorExtraction::default();
    };
    let mut fields = vec![
        ("event_code".to_string(), code.to_string()),
        ("vrf".to_string(), vrf.to_string()),
        ("module".to_string(), module.to_string()),
        ("severity".to_string(), severity.to_string()),
    ];
    if let Some(slot) = group(&found, text, 1).filter(|slot| !slot.is_empty()) {
        fields.push(("slot".to_string(), slot.to_string()));
    }
    SyslogVendorExtraction {
        fields,
        text: js_trim(text.get(end..).unwrap_or("")).to_string(),
        severity: voss_severity(severity),
        ..SyslogVendorExtraction::default()
    }
}

const ISIS: &[(A, &[&str])] = &[(A::InterfaceName, &["$1"]), (A::ProtocolName, &["isis"])];

/// VOSS's events, in Node's order: the first that matches wins.
pub const VOSS_RULES: &[SyslogEventRule] = &[
    // GlobalRouter HW INFO Link Down(1/47)
    rule(
        T::InterfaceDown,
        &[],
        Some(r"^Link Down\(([^)\s]{1,32})\)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceUp,
        &[],
        Some(r"^Link Up\(([^)\s]{1,32})\)"),
        INTERFACE_1,
    ),
    // GlobalRouter SNMP INFO SPBM detected adj DOWN on Port1/14, ...
    rule(
        T::RoutingNeighborDown,
        &[],
        Some(r"^SPBM detected adj DOWN on (?:Port)?([^\s,]{1,32})"),
        ISIS,
    ),
    rule(
        T::RoutingNeighborUp,
        &[],
        Some(r"^SPBM detected adj UP on (?:Port)?([^\s,]{1,32})"),
        ISIS,
    ),
];

/// VOSS's parser.
pub const VOSS: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::ExtremeVoss,
    vendor: "Extreme Networks",
    product: "Fabric Engine, VOSS",
    format: "[time] event-code VRF module SEVERITY",
    attribute_prefix: "extreme",
    vendor_keywords: &["extreme"],
    detect: detect_voss,
    detect_for_known_vendor: None,
    extract: extract_voss,
    rules: VOSS_RULES,
};
