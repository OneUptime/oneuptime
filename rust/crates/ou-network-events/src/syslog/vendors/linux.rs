//! Linux-based devices (`Vendors/Linux.ts`).
//!
//! Access points, gateways and many switches are Linux underneath, and what they send over
//! syslog is what the same programs write on any Linux machine: the kernel's network drivers
//! when a link changes, hostapd when a Wi-Fi client joins or leaves, and the SSH server
//! (OpenSSH or Dropbear) when someone signs in. No maker can be read from such a line, so this
//! parser names none: it only says what happened.
//!
//! ```text
//! kernel: [1234.5] e1000e: eth0 NIC Link is Down
//! hostapd: wlan0: STA 00:11:22:33:44:55 IEEE 802.11: associated
//! sshd[4321]: Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2
//! dropbear[4321]: Bad password attempt for 'admin' from 192.0.2.10:51234
//! ```

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, FieldCondition as F, SyslogEventRule, SyslogParseContext,
    SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::js_trim;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

const PROGRAMS: [&str; 4] = ["kernel", "hostapd", "sshd", "dropbear"];

// "sshd[4321]: " at the start of the content.
static PROGRAM_TAG: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"^(kernel|hostapd|sshd|dropbear)(?:\[[0-9]{1,10}\])?: ?"));
// The kernel's uptime stamp: "[ 1234.567890] ".
static KERNEL_UPTIME: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"^\[ {0,8}[0-9]{1,10}\.[0-9]{1,9}\] ?"));

fn read_program<'t>(context: &SyslogParseContext<'t>) -> Option<(String, &'t str)> {
    let text = context.text;
    if let Some(found) = PROGRAM_TAG.as_ref().and_then(|regex| captures(regex, text)) {
        let program = group(&found, text, 1)?.to_string();
        let end = found.get_match()?.end();
        return Some((program, text.get(end..).unwrap_or("")));
    }
    // RFC 5424 names the program in its own header field, not in the text.
    let app_name = context.app_name.unwrap_or("").to_lowercase();
    PROGRAMS
        .contains(&app_name.as_str())
        .then_some((app_name, text))
}

fn detect(context: &SyslogParseContext<'_>) -> bool {
    read_program(context).is_some()
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    let Some((program, text)) = read_program(context) else {
        return SyslogVendorExtraction::default();
    };
    let without_uptime = KERNEL_UPTIME
        .as_ref()
        .and_then(|regex| regex.find(text))
        .and_then(|found| text.get(found.end()..))
        .unwrap_or(text);
    SyslogVendorExtraction {
        fields: vec![("program".to_string(), program)],
        text: js_trim(without_uptime).to_string(),
        ..SyslogVendorExtraction::default()
    }
}

const SSH: &[(A, &[&str])] = &[
    (A::UserName, &["$1"]),
    (A::ClientAddress, &["$2"]),
    (A::ProtocolName, &["ssh"]),
];

/// Which messages are which events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // e1000e: eth0 NIC Link is Down   /   r8169 0000:02:00.0 eth0: Link is Down
    rule(
        T::InterfaceDown,
        &[("program", F::Is("kernel"))],
        Some(r"(?i)(?-u:\b)([a-z][a-z0-9._-]{1,15}):? (?:NIC )?Link is Down(?-u:\b)"),
        &[(A::InterfaceName, &["$1"])],
    ),
    rule(
        T::InterfaceUp,
        &[("program", F::Is("kernel"))],
        Some(r"(?i)(?-u:\b)([a-z][a-z0-9._-]{1,15}):? (?:NIC )?Link is Up(?-u:\b)"),
        &[(A::InterfaceName, &["$1"])],
    ),
    // wlan0: STA 00:11:22:33:44:55 IEEE 802.11: associated
    rule(
        T::WirelessClientConnected,
        &[("program", F::Is("hostapd"))],
        Some(
            r"(?-u:\b)STA ([0-9a-fA-F:]{17}) IEEE 802\.11: associated(?-u:\b)|(?-u:\b)AP-STA-CONNECTED ([0-9a-fA-F:]{17})(?-u:\b)",
        ),
        &[(A::ClientMac, &["$1", "$2"])],
    ),
    rule(
        T::WirelessClientDisconnected,
        &[("program", F::Is("hostapd"))],
        Some(
            r"(?-u:\b)STA ([0-9a-fA-F:]{17}) IEEE 802\.11: (?:disassociated|deauthenticated)(?-u:\b)|(?-u:\b)AP-STA-DISCONNECTED ([0-9a-fA-F:]{17})(?-u:\b)",
        ),
        &[(A::ClientMac, &["$1", "$2"])],
    ),
    // Failed password for invalid user admin from 192.0.2.10 port 51234 ssh2
    rule(
        T::AuthLoginFailed,
        &[("program", F::Is("sshd"))],
        Some(r"^Failed \S{1,32} for (?:invalid user )?(\S{1,64}) from (\S{1,64}) port [0-9]{1,5}"),
        SSH,
    ),
    // Accepted publickey for admin from 192.0.2.10 port 51234 ssh2
    rule(
        T::AuthLoginSuccess,
        &[("program", F::Is("sshd"))],
        Some(r"^Accepted \S{1,32} for (\S{1,64}) from (\S{1,64}) port [0-9]{1,5}"),
        SSH,
    ),
    // Bad password attempt for 'admin' from 192.0.2.10:51234
    rule(
        T::AuthLoginFailed,
        &[("program", F::Is("dropbear"))],
        Some(
            r"^Bad password attempt for '([^']{0,64})' from ([0-9a-fA-F.:]{3,45}?)(?::[0-9]{1,5})?\s*$",
        ),
        SSH,
    ),
    // Password auth succeeded for 'admin' from 192.0.2.10:51234
    rule(
        T::AuthLoginSuccess,
        &[("program", F::Is("dropbear"))],
        Some(
            r"^(?:Password|Pubkey) auth succeeded for '([^']{0,64})'(?: with \S{1,32} key \S{1,128})? from ([0-9a-fA-F.:]{3,45}?)(?::[0-9]{1,5})?\s*$",
        ),
        SSH,
    ),
];

/// The parser of Linux-based devices.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::Linux,
    vendor: "",
    product: "Linux-based devices (kernel, hostapd, OpenSSH, Dropbear)",
    format: "program: text",
    attribute_prefix: "",
    vendor_keywords: &[],
    detect,
    detect_for_known_vendor: None,
    extract,
    rules: RULES,
};
