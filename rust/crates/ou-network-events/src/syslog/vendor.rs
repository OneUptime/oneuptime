//! One interface for every vendor's syslog (`SyslogVendorParser.ts`).
//!
//! A vendor parser is a catalog entry, not a code path of its own: it says how to tell its
//! messages apart (detect), how to take one apart (extract: its fields, the device's own
//! words, who sent it), and - as data - which messages are which network events (rules).
//! Everything else is shared: [`crate::syslog::normalizer`] runs the catalog over each
//! message and writes what it finds as log attributes, the same for all of them.
//!
//! Adding a vendor is adding a module under `vendors/` and a line in the catalog. Adding an
//! event a vendor already logs is adding a rule to its list.
//!
//! Rules' patterns are written as Node wrote them, in the syntax of `regex-automata` (as the
//! rest of the workspace): JavaScript's `\d`, `\w` and `\b` only know ASCII, so the patterns
//! spell them `[0-9]`, `[A-Za-z0-9_]` and `(?-u:\b)`; a JavaScript `i` flag is `(?i)`. Every
//! pattern is compiled once; one that does not compile never matches, and
//! `every_pattern_compiles` holds them all to compiling.

use crate::attribute::{NetworkEventAttribute, MAX_NETWORK_EVENT_SUBJECT_LENGTH};
use crate::event_type::NetworkEventType;
use crate::syslog::cef::ParsedCef;
use crate::syslog::key_value::parse_key_value_pairs;
use crate::text::{js_prefix, js_trim};
use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use regex_automata::Input;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::LazyLock;

/// The built-in parsers. Stored in logs as `syslog.parser`: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyslogParserId {
    /// `sophos-firewall`
    SophosFirewall,
    /// `fortinet-fortigate`
    FortinetFortiGate,
    /// `cisco`
    Cisco,
    /// `extreme-exos`
    ExtremeExos,
    /// `extreme-voss`
    ExtremeVoss,
    /// `aruba-aos-cx`
    ArubaAosCx,
    /// `aruba-aos-switch`
    ArubaAosSwitch,
    /// `mikrotik-routeros`
    MikroTikRouterOs,
    /// `cambium-enterprise-wifi`
    CambiumEnterpriseWifi,
    /// `ubiquiti-unifi`
    UbiquitiUniFi,
    /// `linux`
    Linux,
    /// `cef`: a CEF message from a product with no parser of its own.
    Cef,
}

impl SyslogParserId {
    /// The parser's id, as logs store it in `syslog.parser`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SophosFirewall => "sophos-firewall",
            Self::FortinetFortiGate => "fortinet-fortigate",
            Self::Cisco => "cisco",
            Self::ExtremeExos => "extreme-exos",
            Self::ExtremeVoss => "extreme-voss",
            Self::ArubaAosCx => "aruba-aos-cx",
            Self::ArubaAosSwitch => "aruba-aos-switch",
            Self::MikroTikRouterOs => "mikrotik-routeros",
            Self::CambiumEnterpriseWifi => "cambium-enterprise-wifi",
            Self::UbiquitiUniFi => "ubiquiti-unifi",
            Self::Linux => "linux",
            Self::Cef => "cef",
        }
    }
}

/// How much of a message detection and the event rules read, in UTF-16 code units. Events are
/// short lines; a megabyte of firewall payload after one is not part of it.
pub const MAX_VENDOR_TEXT_LENGTH: usize = 2048;

/// A syslog message, for the parsers (`SyslogParseInput`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SyslogParseInput<'a> {
    /// The message as it is stored: the log body.
    pub message: &'a str,
    /// Everything after the syslog header, when that is more than `message`: an RFC 3164 tag
    /// is part of many vendors' own format.
    pub content: Option<&'a str>,
    /// The header's host name.
    pub hostname: Option<&'a str>,
    /// The header's program (RFC 5424's APP-NAME, RFC 3164's tag).
    pub app_name: Option<&'a str>,
}

/// What parsers read of a message (`SyslogParseContext`).
#[derive(Debug)]
pub struct SyslogParseContext<'a> {
    /// The content, cut to [`MAX_VENDOR_TEXT_LENGTH`].
    pub text: &'a str,
    /// The whole content, for parsers that read pairs out of long lines.
    pub full_text: &'a str,
    /// The header's host name.
    pub hostname: Option<&'a str>,
    /// The header's program.
    pub app_name: Option<&'a str>,
    /// The CEF message in the line, when it holds one.
    pub cef: Option<ParsedCef>,
    key_values: OnceCell<Vec<(String, String)>>,
}

impl<'a> SyslogParseContext<'a> {
    /// A context over `full_text` (already cut to the key=value reader's limit).
    pub fn new(
        full_text: &'a str,
        hostname: Option<&'a str>,
        app_name: Option<&'a str>,
        cef: Option<ParsedCef>,
    ) -> Self {
        Self {
            text: js_prefix(full_text, MAX_VENDOR_TEXT_LENGTH),
            full_text,
            hostname,
            app_name,
            cef,
            key_values: OnceCell::new(),
        }
    }

    /// The line's key=value pairs, read once and only when a parser asks (`getKeyValues`).
    pub fn key_values(&self) -> &[(String, String)] {
        self.key_values
            .get_or_init(|| parse_key_value_pairs(self.full_text, None, None))
    }

    /// The value of one of the line's pairs.
    pub fn key_value(&self, key: &str) -> Option<&str> {
        self.key_values()
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    }
}

/// Who a message says it is about, in fields of its own format, for matching it to a network
/// device (`SyslogDeviceIdentity`). Most lines say nothing: the address they came from is all
/// there is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyslogDeviceIdentity {
    /// A host name the message gives.
    pub hostname: Option<String>,
    /// A serial number.
    pub serial_number: Option<String>,
    /// A MAC address.
    pub mac_address: Option<String>,
    /// An address.
    pub ip_address: Option<String>,
    /// True when a controller sent the message about a device it manages, so these fields
    /// name that device and not the sender.
    pub managed_device: bool,
}

/// What a parser takes out of a message (`SyslogVendorExtraction`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyslogVendorExtraction {
    /// The message's own fields, stored under the parser's attribute prefix, in order.
    pub fields: Vec<(String, String)>,
    /// The device's own words for what happened, without header or field names.
    pub text: String,
    /// Who the message says it is about.
    pub identity: Option<SyslogDeviceIdentity>,
    /// The syslog severity (0 emergency ... 7 debug) the message itself states, used when it
    /// arrived without a priority.
    pub severity: Option<u8>,
    /// True when what the syslog header gave as the host name is part of the vendor's own
    /// format, and so names no device.
    pub header_hostname_is_not_a_host: bool,
}

impl SyslogVendorExtraction {
    /// One of the message's fields.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

/// What a field must be for a rule to match (`SyslogRuleFieldCondition`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldCondition {
    /// This text, in any case.
    Is(&'static str),
    /// One of these, in any case.
    OneOf(&'static [&'static str]),
    /// Matched somewhere by this pattern.
    Matches(&'static str),
    /// Anything but exactly this text (Node's `/^(?!TEXT$)/`).
    IsNot(&'static str),
}

/// One way a message is an event (`SyslogEventRule`).
#[derive(Debug, Clone, Copy)]
pub struct SyslogEventRule {
    /// The event.
    pub event: NetworkEventType,
    /// Every field named here must match.
    pub when: &'static [(&'static str, FieldCondition)],
    /// And the device's words must match this, when given.
    pub text: Option<&'static str>,
    /// The attributes to store with the event, each from its sources: `$1` is the first group
    /// of the text pattern (`$2` the second, ...), `@name` one of the message's fields, anything
    /// else the value itself. The first source with a value wins.
    pub set: &'static [(NetworkEventAttribute, &'static [&'static str])],
}

/// A rule's shorthand: an event, its field conditions, its text and what it sets.
pub const fn rule(
    event: NetworkEventType,
    when: &'static [(&'static str, FieldCondition)],
    text: Option<&'static str>,
    set: &'static [(NetworkEventAttribute, &'static [&'static str])],
) -> SyslogEventRule {
    SyslogEventRule {
        event,
        when,
        text,
        set,
    }
}

/// A vendor's parser (`SyslogVendorParser`).
#[derive(Debug, Clone, Copy)]
pub struct SyslogVendorParser {
    /// Its id.
    pub id: SyslogParserId,
    /// The maker, as people write it: "Sophos", "Extreme Networks". Empty for the parser of
    /// Linux-based devices, which names none.
    pub vendor: &'static str,
    /// The product line whose messages it reads, as the docs list it.
    pub product: &'static str,
    /// The format, in a few words.
    pub format: &'static str,
    /// The namespace of the message's own fields (`sophos` stores `con_name` as
    /// `sophos.con_name`); empty when the parser adds none.
    pub attribute_prefix: &'static str,
    /// Words that name this maker in a device's vendor or system description, lower case.
    pub vendor_keywords: &'static [&'static str],
    /// Whether the message itself shows it is this product's.
    pub detect: fn(&SyslogParseContext<'_>) -> bool,
    /// Whether a message has this product's shape, for a device already known to be this
    /// maker's. Only for formats without a mark of their own.
    pub detect_for_known_vendor: Option<fn(&SyslogParseContext<'_>) -> bool>,
    /// Takes a message apart.
    pub extract: fn(&SyslogParseContext<'_>) -> SyslogVendorExtraction,
    /// Which messages are which events. The first rule that matches wins.
    pub rules: &'static [SyslogEventRule],
}

/// Whether a line holds `key=` as a pair of its own: at the start of the line or after white
/// space. A cheap first look before the pairs are read (`hasKeyValuePair`).
pub fn has_key_value_pair(text: &str, key: &str) -> bool {
    let needle = format!("{key}=");
    let mut from = 0usize;
    while let Some(found) = text.get(from..).and_then(|rest| rest.find(&needle)) {
        let at = from + found;
        if at == 0 || matches!(text.as_bytes().get(at - 1), Some(b' ' | b'\t' | b'\n')) {
            return true;
        }
        from = at + needle.len();
    }
    false
}

/// A rule that matched (`SyslogRuleMatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyslogRuleMatch {
    /// The event.
    pub event: NetworkEventType,
    /// What it set, in the rule's order.
    pub attributes: Vec<(NetworkEventAttribute, String)>,
    /// Which of the parser's rules matched: its place in the list.
    pub rule_index: usize,
}

static PATTERNS: LazyLock<HashMap<&'static str, Regex>> = LazyLock::new(|| {
    let mut compiled = HashMap::new();
    for pattern in crate::syslog::catalog::all_rule_patterns() {
        if let Ok(regex) = Regex::new(pattern) {
            compiled.insert(pattern, regex);
        }
    }
    compiled
});

/// A rule's pattern, compiled; `None` for one that does not compile, or that no rule of the
/// catalog uses (every rule's patterns are compiled from the catalog).
pub(crate) fn rule_pattern(pattern: &'static str) -> Option<&'static Regex> {
    PATTERNS.get(pattern)
}

/// Compiles a parser's own pattern once (for `LazyLock`s); `None` when it does not compile.
pub fn compile(pattern: &str) -> Option<Regex> {
    Regex::new(pattern).ok()
}

/// The first match of `regex` in `text`, with its groups.
pub fn captures(regex: &Regex, text: &str) -> Option<Captures> {
    let mut found = regex.create_captures();
    regex.search_captures(&Input::new(text), &mut found);
    found.is_match().then_some(found)
}

/// A group of a match, when it took part.
pub fn group<'t>(found: &Captures, text: &'t str, index: usize) -> Option<&'t str> {
    found
        .get_group(index)
        .and_then(|span| text.get(span.start..span.end))
}

fn matches_field_condition(value: Option<&str>, condition: FieldCondition) -> bool {
    let Some(value) = value else {
        return false;
    };
    let lowered = js_trim(value).to_lowercase();
    match condition {
        FieldCondition::Is(text) => text.to_lowercase() == lowered,
        FieldCondition::OneOf(texts) => texts.iter().any(|text| text.to_lowercase() == lowered),
        FieldCondition::Matches(pattern) => {
            rule_pattern(pattern).is_some_and(|regex| regex.is_match(value))
        }
        FieldCondition::IsNot(text) => value != text,
    }
}

fn cap_subject(value: &str) -> String {
    js_prefix(js_trim(value), MAX_NETWORK_EVENT_SUBJECT_LENGTH).to_string()
}

fn resolve_value(
    sources: &[&str],
    extraction: &SyslogVendorExtraction,
    text: &str,
    found: Option<&Captures>,
) -> String {
    for source in sources {
        let value = match source.strip_prefix('$') {
            Some(digit) if digit.len() == 1 && matches!(digit.as_bytes()[0], b'1'..=b'9') => {
                let index = usize::from(digit.as_bytes()[0] - b'0');
                found.and_then(|found| group(found, text, index))
            }
            _ => match source.strip_prefix('@') {
                Some(key) => extraction.field(key),
                None => Some(*source),
            },
        };
        if let Some(value) = value.filter(|value| !js_trim(value).is_empty()) {
            return cap_subject(value);
        }
    }
    String::new()
}

/// The event a message is, by a parser's rules, or `None` when none of them matches
/// (`matchEventRule`). Rules read the device's words cut to [`MAX_VENDOR_TEXT_LENGTH`].
pub fn match_event_rule(
    rules: &[SyslogEventRule],
    extraction: &SyslogVendorExtraction,
) -> Option<SyslogRuleMatch> {
    let text = js_prefix(&extraction.text, MAX_VENDOR_TEXT_LENGTH);
    for (rule_index, rule) in rules.iter().enumerate() {
        let fields_match = rule
            .when
            .iter()
            .all(|(name, condition)| matches_field_condition(extraction.field(name), *condition));
        if !fields_match {
            continue;
        }
        let found = match rule.text {
            Some(pattern) => {
                let Some(found) = rule_pattern(pattern).and_then(|regex| captures(regex, text))
                else {
                    continue;
                };
                Some(found)
            }
            None => None,
        };
        let attributes = rule
            .set
            .iter()
            .filter_map(|(attribute, sources)| {
                let value = resolve_value(sources, extraction, text, found.as_ref());
                (!value.is_empty()).then_some((*attribute, value))
            })
            .collect();
        return Some(SyslogRuleMatch {
            event: rule.event,
            attributes,
            rule_index,
        });
    }
    None
}

/// Whether a device's vendor (its Vendor, or its system description) names a parser's maker
/// (`isVendorOfParser`).
pub fn is_vendor_of_parser(parser: &SyslogVendorParser, device_vendor: Option<&str>) -> bool {
    let lowered = device_vendor.unwrap_or("").to_lowercase();
    !lowered.is_empty()
        && parser
            .vendor_keywords
            .iter()
            .any(|keyword| lowered.contains(keyword))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syslog::catalog::all_rule_patterns;

    #[test]
    fn every_pattern_compiles() {
        for pattern in all_rule_patterns() {
            assert!(rule_pattern(pattern).is_some(), "{pattern}");
        }
    }

    #[test]
    fn a_pair_counts_only_at_the_start_or_after_white_space() {
        assert!(has_key_value_pair("device_name=SFW x=1", "device_name"));
        assert!(has_key_value_pair("a=1 device_name=SFW", "device_name"));
        assert!(has_key_value_pair("a=1\tdevid=FG", "devid"));
        assert!(!has_key_value_pair("my_device_name=SFW", "device_name"));
        assert!(!has_key_value_pair("device_name", "device_name"));
        assert!(has_key_value_pair("xdevid=1 devid=2", "devid"));
    }

    #[test]
    fn the_first_source_with_a_value_wins_and_values_are_cut() {
        let extraction = SyslogVendorExtraction {
            fields: vec![
                ("old".to_string(), "  ".to_string()),
                ("new".to_string(), "x".repeat(300)),
                ("kind".to_string(), " Link ".to_string()),
            ],
            text: "up".to_string(),
            ..SyslogVendorExtraction::default()
        };
        const RULES: &[SyslogEventRule] = &[rule(
            NetworkEventType::InterfaceUp,
            &[("kind", FieldCondition::OneOf(&["port", "LINK"]))],
            None,
            &[
                (
                    NetworkEventAttribute::InterfaceName,
                    &["$1", "@old", "@new"],
                ),
                (NetworkEventAttribute::ProtocolName, &["@missing", "lldp"]),
                (NetworkEventAttribute::UserName, &["@missing"]),
            ],
        )];
        let found = match_event_rule(RULES, &extraction);
        assert_eq!(
            found,
            Some(SyslogRuleMatch {
                event: NetworkEventType::InterfaceUp,
                attributes: vec![
                    (NetworkEventAttribute::InterfaceName, "x".repeat(256)),
                    (NetworkEventAttribute::ProtocolName, "lldp".to_string()),
                ],
                rule_index: 0,
            })
        );
        // A field a condition names must be there.
        let empty = SyslogVendorExtraction::default();
        assert_eq!(match_event_rule(RULES, &empty), None);
    }

    #[test]
    fn a_vendor_is_known_by_its_keywords() {
        let cisco = crate::syslog::vendors::cisco::PARSER;
        assert!(is_vendor_of_parser(
            &cisco,
            Some("Cisco IOS Software, C2960")
        ));
        assert!(!is_vendor_of_parser(&cisco, Some("Juniper")));
        assert!(!is_vendor_of_parser(&cisco, Some("")));
        assert!(!is_vendor_of_parser(&cisco, None));
    }
}
