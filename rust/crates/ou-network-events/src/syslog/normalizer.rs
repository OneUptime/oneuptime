//! From a vendor's line to attributes anyone can search (`SyslogEventNormalizer.ts`).
//!
//! Runs once per syslog message, whichever way it arrived, and answers three questions:
//!
//! 1. Whose format is this? The catalog's parsers are asked in turn; a CEF message is read as
//!    CEF first.
//! 2. What does it say? The message's own fields, under the parser's prefix
//!    (`cisco.mnemonic`, `cef.src`).
//! 3. Is it something that happened on the network? If one of the parser's rules matches, the
//!    event's name and what it is about (`event.name` = `interface.down`,
//!    `network.interface.name` = `Gi0/1`).
//!
//! It also reads who the message says it is from - a host name, a serial number, a MAC address
//! - for matching it to a network device. Nothing here fails a message: a line no parser knows
//! comes back with no attributes and is stored as it always was. Everything is bounded: parsers
//! and rules read at most [`MAX_VENDOR_TEXT_LENGTH`] units, key=value and CEF pairs have the
//! ceilings of their own readers.

use crate::attribute::{
    NetworkEventAttribute as A, MAX_NETWORK_EVENT_MESSAGE_LENGTH, NETWORK_EVENT_DOMAIN,
};
use crate::event_type::NetworkEventType;
use crate::log::network_event_class_attributes;
use crate::syslog::catalog::SYSLOG_VENDOR_PARSERS;
use crate::syslog::cef::{cef_severity_to_syslog_severity, find_cef_start, parse_cef, ParsedCef};
use crate::syslog::key_value::MAX_KEY_VALUE_INPUT_LENGTH;
use crate::syslog::vendor::{
    is_vendor_of_parser, match_event_rule, SyslogDeviceIdentity, SyslogParseContext,
    SyslogParseInput, SyslogParserId, SyslogVendorParser, MAX_VENDOR_TEXT_LENGTH,
};
use crate::text::{js_prefix, js_trim};
use serde_json::{Map, Value};

/// The attribute prefix of a CEF message's header and extension fields.
pub const CEF_ATTRIBUTE_PREFIX: &str = "cef";
/// `syslog.parser`: the built-in parser that read a message (`SyslogAttribute.Parser`).
pub const SYSLOG_PARSER_ATTRIBUTE: &str = "syslog.parser";
/// `syslog.vendor`: who made the device, read from the message (`SyslogAttribute.Vendor`).
pub const SYSLOG_VENDOR_ATTRIBUTE: &str = "syslog.vendor";

/// What a syslog message says, beyond its header (`NormalizedSyslogMessage`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NormalizedSyslogMessage {
    /// The parser that read the message, or `None` when none knows it.
    pub parser_id: Option<SyslogParserId>,
    /// The maker, as the parser names it or the CEF header says.
    pub vendor: Option<String>,
    /// The event the message is.
    pub event: Option<NetworkEventType>,
    /// Which of the parser's rules said so: its place in the parser's list.
    pub rule_index: Option<usize>,
    /// What to store with the log, beside what it already carries. Every value is text.
    pub attributes: Map<String, Value>,
    /// Who the message itself says it is about, in fields of its own format.
    pub identity: SyslogDeviceIdentity,
    /// The host name of the syslog header - the sender's own word for itself. Left out when
    /// the header has none, and when what stands there is part of the vendor's format.
    pub header_hostname: Option<String>,
    /// The syslog severity (0 to 7) the message itself states, if it does.
    pub severity: Option<u8>,
}

impl NormalizedSyslogMessage {
    /// Whether the message is a network event (Node's probe's `isNetworkEvent`).
    pub fn is_network_event(&self) -> bool {
        self.event.is_some()
    }
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(js_trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// `prefix.key`, with every character a key may not hold written `_` (one for each UTF-16 code
/// unit, as Node replaced them); `None` for a key that is then nothing, or `__proto__`.
fn to_attribute_key(prefix: &str, key: &str) -> Option<String> {
    let mut safe = String::with_capacity(key.len());
    for c in key.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | '-') {
            safe.push(c);
        } else {
            for _ in 0..c.len_utf16() {
                safe.push('_');
            }
        }
    }
    (!safe.is_empty() && safe != "__proto__").then(|| format!("{prefix}.{safe}"))
}

fn insert(attributes: &mut Map<String, Value>, key: impl Into<String>, value: impl Into<String>) {
    attributes.insert(key.into(), Value::String(value.into()));
}

fn add_cef_attributes(attributes: &mut Map<String, Value>, cef: &ParsedCef) {
    for (key, value) in [
        ("vendor", &cef.device_vendor),
        ("product", &cef.device_product),
        ("device_version", &cef.device_version),
        ("event_class_id", &cef.device_event_class_id),
        ("name", &cef.name),
        ("severity", &cef.severity),
    ] {
        if !value.is_empty() {
            insert(
                attributes,
                format!("{CEF_ATTRIBUTE_PREFIX}.{key}"),
                value.clone(),
            );
        }
    }
    for (key, value) in &cef.extensions {
        // A header field keeps its name: an extension pair called "name" or "vendor" does not
        // replace it.
        if let Some(key) = to_attribute_key(CEF_ATTRIBUTE_PREFIX, key) {
            if !attributes.contains_key(&key) {
                insert(attributes, key, value.clone());
            }
        }
    }
}

fn cef_extension<'c>(cef: &'c ParsedCef, key: &str) -> Option<&'c str> {
    cef.extensions
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

// Who a CEF message says sent it, by the standard's own keys.
fn read_cef_identity(cef: &ParsedCef) -> SyslogDeviceIdentity {
    SyslogDeviceIdentity {
        hostname: non_empty(cef_extension(cef, "dvchost")),
        ip_address: non_empty(cef_extension(cef, "dvc")),
        mac_address: non_empty(cef_extension(cef, "dvcmac")),
        serial_number: non_empty(cef_extension(cef, "deviceExternalId")),
        managed_device: false,
    }
}

fn merge_identity(
    preferred: Option<&SyslogDeviceIdentity>,
    fallback: &SyslogDeviceIdentity,
) -> SyslogDeviceIdentity {
    let pick = |mine: Option<&Option<String>>, theirs: &Option<String>| {
        non_empty(mine.and_then(Option::as_deref)).or_else(|| non_empty(theirs.as_deref()))
    };
    SyslogDeviceIdentity {
        hostname: pick(preferred.map(|p| &p.hostname), &fallback.hostname),
        serial_number: pick(preferred.map(|p| &p.serial_number), &fallback.serial_number),
        mac_address: pick(preferred.map(|p| &p.mac_address), &fallback.mac_address),
        ip_address: pick(preferred.map(|p| &p.ip_address), &fallback.ip_address),
        managed_device: preferred.is_some_and(|p| p.managed_device) || fallback.managed_device,
    }
}

fn find_parser(
    context: &SyslogParseContext<'_>,
    device_vendor: Option<&str>,
) -> Option<&'static SyslogVendorParser> {
    if let Some(parser) = SYSLOG_VENDOR_PARSERS
        .iter()
        .find(|parser| (parser.detect)(context))
    {
        return Some(parser);
    }
    // A format with no mark of its own, from a device whose maker is known.
    if device_vendor.is_some_and(|vendor| !vendor.is_empty()) {
        return SYSLOG_VENDOR_PARSERS.iter().find(|parser| {
            parser
                .detect_for_known_vendor
                .is_some_and(|detect| is_vendor_of_parser(parser, device_vendor) && detect(context))
        });
    }
    None
}

/// What a syslog message says, beyond its header (`SyslogEventNormalizer.normalize`).
/// `device_vendor` is the maker of the network device the message is from, when it is known:
/// it lets a format with no mark of its own be read with its maker's parser.
pub fn normalize(
    input: &SyslogParseInput<'_>,
    device_vendor: Option<&str>,
) -> NormalizedSyslogMessage {
    let mut result = NormalizedSyslogMessage {
        header_hostname: non_empty(input.hostname),
        ..NormalizedSyslogMessage::default()
    };

    let source = match input.content {
        Some(content) if !content.is_empty() => content,
        _ => input.message,
    };
    let full_text = js_prefix(source, MAX_KEY_VALUE_INPUT_LENGTH);
    if full_text.is_empty() {
        return result;
    }
    let cef = find_cef_start(full_text).and_then(|_| parse_cef(full_text));
    let context = SyslogParseContext::new(full_text, input.hostname, input.app_name, cef);
    let mut identity = SyslogDeviceIdentity::default();

    if let Some(cef) = &context.cef {
        add_cef_attributes(&mut result.attributes, cef);
        identity = merge_identity(Some(&read_cef_identity(cef)), &identity);
        if let Some(vendor) = non_empty(Some(&cef.device_vendor)) {
            result.vendor = Some(vendor);
        }
        result.parser_id = Some(SyslogParserId::Cef);
        result.severity = cef_severity_to_syslog_severity(&cef.severity);
    }

    if let Some(parser) = find_parser(&context, device_vendor) {
        let extraction = (parser.extract)(&context);
        result.parser_id = Some(parser.id);
        if !parser.vendor.is_empty() {
            result.vendor = Some(parser.vendor.to_string());
        }
        if !parser.attribute_prefix.is_empty() {
            for (key, value) in &extraction.fields {
                if let Some(key) = to_attribute_key(parser.attribute_prefix, key) {
                    insert(&mut result.attributes, key, value.clone());
                }
            }
        }
        if extraction.header_hostname_is_not_a_host {
            result.header_hostname = None;
        }
        identity = merge_identity(extraction.identity.as_ref(), &identity);
        if extraction.severity.is_some() {
            result.severity = extraction.severity;
        }

        if let Some(found) = match_event_rule(parser.rules, &extraction) {
            result.event = Some(found.event);
            result.rule_index = Some(found.rule_index);
            let name = found.event.as_str();
            insert(
                &mut result.attributes,
                A::Domain.key(),
                NETWORK_EVENT_DOMAIN,
            );
            insert(&mut result.attributes, A::Name.key(), name);
            for (key, value) in network_event_class_attributes(name) {
                insert(&mut result.attributes, key, value);
            }
            for (attribute, value) in found.attributes {
                insert(&mut result.attributes, attribute.key(), value);
            }
            let words = js_trim(&extraction.text);
            if !words.is_empty() {
                insert(
                    &mut result.attributes,
                    A::Message.key(),
                    js_prefix(words, MAX_NETWORK_EVENT_MESSAGE_LENGTH),
                );
            }
        }
    }

    if let Some(parser_id) = result.parser_id {
        insert(
            &mut result.attributes,
            SYSLOG_PARSER_ATTRIBUTE,
            parser_id.as_str(),
        );
    }
    if let Some(vendor) = result.vendor.clone() {
        insert(&mut result.attributes, SYSLOG_VENDOR_ATTRIBUTE, vendor);
    }
    result.identity = identity;
    result
}

/// How much of a message's text the vendor parsers read, for callers that cut it themselves.
pub const MAX_NORMALIZED_TEXT_LENGTH: usize = MAX_VENDOR_TEXT_LENGTH;
