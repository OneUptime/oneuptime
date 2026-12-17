//! HPE Aruba Networking: AOS-CX and AOS-Switch (`Vendors/Aruba.ts`).
//!
//! AOS-CX writes `Event|ID|LOG_SEVERITY|role|slot|text`; AOS-Switch (ArubaOS-Switch, ProCurve)
//! writes its Event Log's line, `00077 ports: port 3 is now off-line`, with or without the
//! event number. The fields are stored under `aruba.`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, FieldCondition as F, SyslogEventRule, SyslogParseContext,
    SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::js_trim;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

static AOS_CX_EVENT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"(?-u:\b)Event\|([0-9]{1,6})\|LOG_([A-Z]{3,8})\|([^|]{0,16})\|([^|]{0,16})\|")
});

fn aos_cx_severity(level: &str) -> Option<u8> {
    match level {
        "EMER" => Some(0),
        "ALERT" => Some(1),
        "CRIT" => Some(2),
        "ERR" => Some(3),
        "WARN" => Some(4),
        "NOTICE" => Some(5),
        "INFO" => Some(6),
        "DEBUG" => Some(7),
        _ => None,
    }
}

fn detect_aos_cx(context: &SyslogParseContext<'_>) -> bool {
    context.text.contains("Event|")
        && AOS_CX_EVENT
            .as_ref()
            .is_some_and(|regex| regex.is_match(context.text))
}

fn extract_aos_cx(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let text = context.text;
    let Some(found) = AOS_CX_EVENT
        .as_ref()
        .and_then(|regex| captures(regex, text))
    else {
        return SyslogVendorExtraction::default();
    };
    let (Some(event_id), Some(severity), Some(end)) = (
        group(&found, text, 1),
        group(&found, text, 2),
        found.get_match().map(|m| m.end()),
    ) else {
        return SyslogVendorExtraction::default();
    };
    let mut fields = vec![
        ("event_id".to_string(), event_id.to_string()),
        ("severity".to_string(), severity.to_string()),
    ];
    for (index, name) in [(3, "role"), (4, "slot")] {
        if let Some(value) = group(&found, text, index).filter(|value| !value.is_empty()) {
            fields.push((name.to_string(), value.to_string()));
        }
    }
    SyslogVendorExtraction {
        fields,
        text: js_trim(text.get(end..).unwrap_or("")).to_string(),
        severity: aos_cx_severity(severity),
        ..SyslogVendorExtraction::default()
    }
}

const INTERFACE_1: &[(A, &[&str])] = &[(A::InterfaceName, &["$1"])];
const HARDWARE_1: &[(A, &[&str])] = &[(A::HardwareName, &["$1"])];

/// AOS-CX's events, in Node's order: the first that matches wins.
pub const AOS_CX_RULES: &[SyslogEventRule] = &[
    // "Link status for interface {interface} is {state}"
    rule(
        T::InterfaceDown,
        &[],
        Some(r"(?i)^Link status for interface (\S{1,64}) is down(?-u:\b)"),
        INTERFACE_1,
    ),
    rule(
        T::InterfaceUp,
        &[],
        Some(r"(?i)^Link status for interface (\S{1,64}) is up(?-u:\b)"),
        INTERFACE_1,
    ),
    // "PSU {name} changed state to {state}"
    rule(
        T::HardwarePowerSupplyOk,
        &[],
        Some(r"(?i)^(PSU \S{1,32}) changed state to ok(?-u:\b)"),
        HARDWARE_1,
    ),
    rule(
        T::HardwarePowerSupplyFailed,
        &[],
        Some(r"(?i)^(PSU \S{1,32}) changed state to (?:fault|fail|absent|warning)"),
        HARDWARE_1,
    ),
    // "Status of fan {FanName} has changed from {OldStatus} to {NewStatus}"
    rule(
        T::HardwareFanOk,
        &[],
        Some(r"(?i)^Status of (fan \S{1,32}) has changed from \S{1,32} to ok(?-u:\b)"),
        HARDWARE_1,
    ),
    rule(
        T::HardwareFanFailed,
        &[],
        Some(r"(?i)^Status of (fan \S{1,32}) has changed from \S{1,32} to (?:fault|fail)"),
        HARDWARE_1,
    ),
];

/// AOS-CX's parser.
pub const AOS_CX: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::ArubaAosCx,
    vendor: "HPE Aruba Networking",
    product: "AOS-CX",
    format: "Event|ID|LOG_SEVERITY|role|slot|text",
    attribute_prefix: "aruba",
    vendor_keywords: &["aruba", "hpe", "hewlett"],
    detect: detect_aos_cx,
    detect_for_known_vendor: None,
    extract: extract_aos_cx,
    rules: AOS_CX_RULES,
};

// "00077 ports: port 3 is now off-line", with the Event Log's own prefix or without.
static AOS_SWITCH_NUMBERED: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(
        r"^(?:[IWMDE] [0-9]{2}/[0-9]{2}/[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} )?([0-9]{5}) ([A-Za-z][A-Za-z0-9_-]{0,31}): ",
    )
});
// The same line from a switch that does not send the number.
static AOS_SWITCH_UNNUMBERED: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"^([A-Za-z][A-Za-z0-9_-]{0,31}): "));
// JavaScript's `.` is anything but a line terminator.
static AOS_SWITCH_PORT_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(
        r"^(?:ports|FFI|stp|chassis|system): [^\n\r\x{2028}\x{2029}]{0,40}(?-u:\b)port \S{1,32} is(?-u:\b)",
    )
});

fn detect_aos_switch(context: &SyslogParseContext<'_>) -> bool {
    AOS_SWITCH_NUMBERED
        .as_ref()
        .is_some_and(|regex| regex.is_match(context.text))
}

fn detect_aos_switch_for_known_vendor(context: &SyslogParseContext<'_>) -> bool {
    AOS_SWITCH_PORT_TEXT
        .as_ref()
        .is_some_and(|regex| regex.is_match(context.text))
}

fn extract_aos_switch(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let text = context.text;
    let after = |end: usize| js_trim(text.get(end..).unwrap_or("")).to_string();
    if let Some(found) = AOS_SWITCH_NUMBERED
        .as_ref()
        .and_then(|regex| captures(regex, text))
    {
        if let (Some(event_id), Some(module), Some(end)) = (
            group(&found, text, 1),
            group(&found, text, 2),
            found.get_match().map(|m| m.end()),
        ) {
            return SyslogVendorExtraction {
                fields: vec![
                    ("event_id".to_string(), event_id.to_string()),
                    ("module".to_string(), module.to_string()),
                ],
                text: after(end),
                ..SyslogVendorExtraction::default()
            };
        }
    }
    if let Some(found) = AOS_SWITCH_UNNUMBERED
        .as_ref()
        .and_then(|regex| captures(regex, text))
    {
        if let (Some(module), Some(end)) =
            (group(&found, text, 1), found.get_match().map(|m| m.end()))
        {
            return SyslogVendorExtraction {
                fields: vec![("module".to_string(), module.to_string())],
                text: after(end),
                ..SyslogVendorExtraction::default()
            };
        }
    }
    SyslogVendorExtraction::default()
}

/// AOS-Switch's events, in Node's order: the first that matches wins.
pub const AOS_SWITCH_RULES: &[SyslogEventRule] = &[
    // 00077 ports: port 3 is now off-line
    rule(
        T::InterfaceDown,
        &[("module", F::Is("ports"))],
        Some(r"(?-u:\b)port (\S{1,32}) is now off-line(?-u:\b)"),
        INTERFACE_1,
    ),
    // 00076 ports: port 3 is now on-line
    rule(
        T::InterfaceUp,
        &[("module", F::Is("ports"))],
        Some(r"(?-u:\b)port (\S{1,32}) is now on-line(?-u:\b)"),
        INTERFACE_1,
    ),
];

/// AOS-Switch's parser.
pub const AOS_SWITCH: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::ArubaAosSwitch,
    vendor: "HPE Aruba Networking",
    product: "AOS-Switch (ArubaOS-Switch, ProCurve)",
    format: "event number, module, text",
    attribute_prefix: "aruba",
    vendor_keywords: &["aruba", "hpe", "hewlett", "procurve"],
    detect: detect_aos_switch,
    detect_for_known_vendor: Some(detect_aos_switch_for_known_vendor),
    extract: extract_aos_switch,
    rules: AOS_SWITCH_RULES,
};
