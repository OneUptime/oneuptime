//! MikroTik RouterOS (`Vendors/MikroTik.ts`).
//!
//! RouterOS writes each log entry's topics first - the feature, then how important it is - and
//! then the entry: `system,error,critical login failure for user admin from 192.168.88.17 via
//! ssh`. It can also send BSD syslog with no topics, and CEF, whose event name is the topics
//! and whose `msg` is the entry. The topics are stored as `mikrotik.topics`.

use crate::attribute::NetworkEventAttribute as A;
use crate::event_type::NetworkEventType as T;
use crate::syslog::vendor::{
    captures, compile, group, rule, FieldCondition as F, SyslogDeviceIdentity, SyslogEventRule,
    SyslogParseContext, SyslogParserId, SyslogVendorExtraction, SyslogVendorParser,
};
use crate::text::{is_js_whitespace, js_trim};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

// Topics RouterOS writes first: the feature, then how important it is. Node's pattern ends with
// `(?=\S)`, which `topics_of` checks by hand.
static TOPICS: LazyLock<Option<Regex>> =
    LazyLock::new(|| compile(r"^((?:[a-z][a-z0-9-]{1,24},){1,6}[a-z][a-z0-9-]{1,24}) "));

// At least one of these is among an entry's topics.
const SEVERITY_TOPICS: [&str; 5] = ["debug", "info", "warning", "error", "critical"];

// What RouterOS writes when it sends no topics: the messages the rules know. JavaScript's `.`
// is anything but a line terminator.
static KNOWN_MESSAGE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    compile(
        r"^(?:login failure for user [^\n\r\x{2028}\x{2029}]{1,64} from \S{1,64} via \S{1,16}|user \S{1,64} logged (?:in|out) from \S{1,64} via \S{1,16}|\S{1,32} link (?:up|down)(?-u:\b)|router (?:was )?rebooted(?-u:\b))",
    )
});

fn severity_of_topics(topics: &str) -> Option<u8> {
    let topics: Vec<&str> = topics.split(',').collect();
    if topics.contains(&"error") || topics.contains(&"critical") {
        Some(3)
    } else if topics.contains(&"warning") {
        Some(4)
    } else if topics.contains(&"info") {
        Some(6)
    } else if topics.contains(&"debug") {
        Some(7)
    } else {
        None
    }
}

/// The topics and the rest of an entry that starts with them.
fn topics_of(text: &str) -> Option<(&str, &str)> {
    let found = captures(TOPICS.as_ref()?, text)?;
    let end = found.get_match()?.end();
    let rest = text.get(end..)?;
    if rest.chars().next().is_none_or(is_js_whitespace) {
        return None;
    }
    let topics = group(&found, text, 1)?;
    topics
        .split(',')
        .any(|topic| SEVERITY_TOPICS.contains(&topic))
        .then_some((topics, js_trim(rest)))
}

fn cef_extension<'c>(context: &'c SyslogParseContext<'_>, key: &str) -> Option<&'c str> {
    context.cef.as_ref().and_then(|cef| {
        cef.extensions
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    })
}

fn detect(context: &SyslogParseContext<'_>) -> bool {
    match &context.cef {
        Some(cef) => cef.device_vendor.to_lowercase() == "mikrotik",
        None => topics_of(context.text).is_some(),
    }
}

fn detect_for_known_vendor(context: &SyslogParseContext<'_>) -> bool {
    KNOWN_MESSAGE
        .as_ref()
        .is_some_and(|regex| regex.is_match(context.text))
}

fn extract(context: &SyslogParseContext<'_>) -> SyslogVendorExtraction {
    if let Some(cef) = &context.cef {
        // The event's name is its topics; the entry is in msg.
        let topics = cef.name.as_str();
        return SyslogVendorExtraction {
            fields: if topics.is_empty() {
                Vec::new()
            } else {
                vec![("topics".to_string(), topics.to_string())]
            },
            text: cef_extension(context, "msg").unwrap_or("").to_string(),
            identity: Some(SyslogDeviceIdentity {
                hostname: cef_extension(context, "dvchost").map(str::to_string),
                ip_address: cef_extension(context, "dvc").map(str::to_string),
                ..SyslogDeviceIdentity::default()
            }),
            severity: severity_of_topics(topics),
            ..SyslogVendorExtraction::default()
        };
    }
    if let Some((topics, rest)) = topics_of(context.text) {
        return SyslogVendorExtraction {
            fields: vec![("topics".to_string(), topics.to_string())],
            text: rest.to_string(),
            severity: severity_of_topics(topics),
            ..SyslogVendorExtraction::default()
        };
    }
    SyslogVendorExtraction {
        text: js_trim(context.text).to_string(),
        ..SyslogVendorExtraction::default()
    }
}

const SIGN_IN: &[(A, &[&str])] = &[
    (A::UserName, &["$1"]),
    (A::ClientAddress, &["$2"]),
    (A::ProtocolName, &["$3"]),
];

/// Which entries are which events, in Node's order: the first that matches wins.
pub const RULES: &[SyslogEventRule] = &[
    // system,error,critical login failure for user admin from 192.168.88.17 via ssh
    rule(
        T::AuthLoginFailed,
        &[],
        Some(
            r"^login failure for user ([^\n\r\x{2028}\x{2029}]{1,64}) from (\S{1,64}) via (\S{1,16})\s*$",
        ),
        SIGN_IN,
    ),
    // system,info,account user admin logged in from 10.1.101.212 via winbox
    rule(
        T::AuthLoginSuccess,
        &[],
        Some(r"^user (\S{1,64}) logged in from (\S{1,64}) via (\S{1,16})"),
        SIGN_IN,
    ),
    // interface,info ether2 link up (speed 1G, full duplex)
    rule(
        T::InterfaceUp,
        &[],
        Some(r"^(\S{1,32}) link up(?-u:\b)"),
        &[(A::InterfaceName, &["$1"])],
    ),
    // interface,info ether1 link down
    rule(
        T::InterfaceDown,
        &[],
        Some(r"^(\S{1,32}) link down(?-u:\b)"),
        &[(A::InterfaceName, &["$1"])],
    ),
    // system,info router rebooted
    rule(
        T::DeviceReboot,
        &[],
        Some(r"^router (?:was )?rebooted(?-u:\b)"),
        &[],
    ),
    // system,info mangle rule changed by admin
    rule(
        T::DeviceConfigChange,
        &[("topics", F::Matches(r"^system,info$"))],
        Some(r"(?-u:\b)(?:added|changed|removed|moved) by (\S{1,64})\s*$"),
        &[(A::UserName, &["$1"])],
    ),
];

/// MikroTik RouterOS's parser.
pub const PARSER: SyslogVendorParser = SyslogVendorParser {
    id: SyslogParserId::MikroTikRouterOs,
    vendor: "MikroTik",
    product: "RouterOS",
    format: "topics and message, BSD syslog, or CEF",
    attribute_prefix: "mikrotik",
    vendor_keywords: &["mikrotik", "routeros"],
    detect,
    detect_for_known_vendor: Some(detect_for_known_vendor),
    extract,
    rules: RULES,
};
