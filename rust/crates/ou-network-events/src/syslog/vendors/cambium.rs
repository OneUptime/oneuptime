//! Cambium Networks Enterprise Wi-Fi: cnPilot, XV, XE, XH (`Vendors/Cambium.ts`).
//!
//! Each event starts with its mnemonic, `MODULE-SEVERITY-EVENT`, then the text Cambium's event
//! list gives it: `WIRELESS-6-CLIENT-CONNECTED Client [00:11:22:33:44:55] connected to WLAN
//! [Staff]`. Some firmware writes the mnemonic where the syslog header's host name goes; the
//! header's host name then names no device. The fields are stored as `cambium.module`,
//! `cambium.severity` and `cambium.event`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, SyslogEventRule, SyslogParseContext, SyslogParserId,
    SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::{is_js_whitespace, js_trim};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

// Node's pattern ends with `(?=\S)`, which `read_mnemonic` checks by hand.
static MNEMONIC: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"^([A-Z][A-Z0-9]{1,15})-([1-7])-([A-Z][A-Z0-9]{0,23}(?:-[A-Z0-9]{1,24}){0,6}) ")
});
static MNEMONIC_AS_HOST: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(r"^([A-Z][A-Z0-9]{1,15})-([1-7])-([A-Z][A-Z0-9]{0,23}(?:-[A-Z0-9]{1,24}){0,6})$")
});
static KNOWN_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(
        r"^(?:Client \[[^\]]{1,32}\] (?:connected to|disconnected from|disconnect-info|failed handshake on) |System rebooted due to watchdog reset|Administrator initiated system reboot|Restarting system, free memory|System configuration change applied|Tunnel on interface ?\[)",
    )
});

struct Mnemonic<'t> {
    module: &'t str,
    severity: &'t str,
    event: &'t str,
    text: &'t str,
    is_in_place_of_host: bool,
}

fn is_known_text(text: &str) -> bool {
    KNOWN_TEXT
        .as_ref()
        .is_some_and(|regex| regex.is_match(text))
}

fn read_mnemonic<'t>(context: &SyslogParseContext<'t>) -> Option<Mnemonic<'t>> {
    let text = context.text;
    if let Some(found) = MNEMONIC.as_ref().and_then(|regex| captures(regex, text)) {
        let end = found.get_match()?.end();
        let rest = text.get(end..)?;
        if rest.chars().next().is_some_and(|c| !is_js_whitespace(c)) {
            return Some(Mnemonic {
                module: group(&found, text, 1)?,
                severity: group(&found, text, 2)?,
                event: group(&found, text, 3)?,
                text: js_trim(rest),
                is_in_place_of_host: false,
            });
        }
    }
    let hostname = context.hostname.unwrap_or("");
    let found = MNEMONIC_AS_HOST
        .as_ref()
        .and_then(|regex| captures(regex, hostname))?;
    if !is_known_text(text) {
        return None;
    }
    Some(Mnemonic {
        module: group(&found, hostname, 1)?,
        severity: group(&found, hostname, 2)?,
        event: group(&found, hostname, 3)?,
        text: js_trim(text),
        is_in_place_of_host: true,
    })
}

fn detect(context: &SyslogParseContext<'_>) -> bool {
    read_mnemonic(context).is_some()
}

fn detect_for_known_vendor(context: &SyslogParseContext<'_>) -> bool {
    is_known_text(context.text)
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let Some(mnemonic) = read_mnemonic(context) else {
        return SyslogVendorExtraction {
            text: js_trim(context.text).to_string(),
            ..SyslogVendorExtraction::default()
        };
    };
    SyslogVendorExtraction {
        fields: vec![
            ("module".to_string(), mnemonic.module.to_string()),
            ("severity".to_string(), mnemonic.severity.to_string()),
            ("event".to_string(), mnemonic.event.to_string()),
        ],
        text: mnemonic.text.to_string(),
        severity: mnemonic.severity.parse().ok(),
        header_hostname_is_not_a_host: mnemonic.is_in_place_of_host,
        ..SyslogVendorExtraction::default()
    }
}

const CLIENT: &[(A, &[&str])] = &[(A::ClientMac, &["$1"]), (A::WifiSsid, &["$2"])];
const TUNNEL: &[(A, &[&str])] = &[(A::VpnTunnelName, &["$1"])];

/// Which events are which network events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // clientConnected: "Client [client] connected to wireless lan [wlan]"
    rule(
        T::WirelessClientConnected,
        &[],
        Some(r"^Client \[([^\]]{1,32})\] connected to (?:wireless lan|WLAN) \[([^\]]{1,64})\]"),
        CLIENT,
    ),
    // clientDisconnected: "Client [client] disconnected from WLAN [wlan], after ..."
    rule(
        T::WirelessClientDisconnected,
        &[],
        Some(
            r"^Client \[([^\]]{1,32})\] disconnected from (?:wireless lan|WLAN) \[([^\]]{1,64})\]",
        ),
        CLIENT,
    ),
    // watchdogReset, adminReboot and lowMemoryRestart.
    rule(
        T::DeviceReboot,
        &[],
        Some(
            r"^System rebooted due to watchdog reset(?-u:\b)|^Administrator initiated system reboot(?-u:\b)|^Restarting system, free memory(?-u:\b)",
        ),
        &[],
    ),
    // configApplied: "System configuration change applied"
    rule(
        T::DeviceConfigChange,
        &[],
        Some(r"^System configuration change applied(?-u:\b)"),
        &[],
    ),
    // tunnelDown: "Tunnel on interface[interface] went down"
    rule(
        T::VpnTunnelDown,
        &[],
        Some(r"^Tunnel on interface ?\[([^\]]{1,64})\] went down(?-u:\b)"),
        TUNNEL,
    ),
    // tunnelUp: "Tunnel on interface[interface] is up and running"
    rule(
        T::VpnTunnelUp,
        &[],
        Some(r"^Tunnel on interface ?\[([^\]]{1,64})\] is up and running(?-u:\b)"),
        TUNNEL,
    ),
];

/// Cambium Enterprise Wi-Fi's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::CambiumEnterpriseWifi,
    vendor: "Cambium Networks",
    product: "Enterprise Wi-Fi (cnPilot, XV, XE, XH)",
    format: "MODULE-SEVERITY-EVENT",
    attribute_prefix: "cambium",
    vendor_keywords: &["cambium"],
    detect,
    detect_for_known_vendor: Some(detect_for_known_vendor),
    extract,
    rules: RULES,
};
