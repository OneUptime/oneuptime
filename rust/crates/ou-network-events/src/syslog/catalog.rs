//! The built-in syslog parsers, in the order they are tried (`SyslogVendorCatalog.ts`).
//!
//! A message is read by the first parser that recognises it. The order only matters where two
//! could claim a line, and it goes from the most certain mark to the least: a CEF header naming
//! the vendor, key=value layouts with a vendor's own field names, marks no other vendor writes
//! (`%FACILITY-SEVERITY-MNEMONIC`, ...), and last the programs every Linux-based device runs.

use crate::syslog::vendor::{FieldCondition, SyslogParserId, SyslogVendorParser};
use crate::syslog::vendors::{
    aruba, cambium, cisco, extreme, fortinet, linux, mikrotik, sophos, unifi,
};

/// The parsers, in the order they are tried.
pub const SYSLOG_VENDOR_PARSERS: &[SyslogVendorParser] = &[
    unifi::PARSER,
    sophos::PARSER,
    fortinet::PARSER,
    cisco::PARSER,
    extreme::EXOS,
    extreme::VOSS,
    aruba::AOS_CX,
    aruba::AOS_SWITCH,
    mikrotik::PARSER,
    cambium::PARSER,
    linux::PARSER,
];

/// The parser of an id.
pub fn parser(id: SyslogParserId) -> Option<&'static SyslogVendorParser> {
    SYSLOG_VENDOR_PARSERS.iter().find(|parser| parser.id == id)
}

/// The makers the parsers read, each once, in catalog order (`getVendors`). The parser for
/// Linux-based devices names none.
pub fn vendors() -> Vec<&'static str> {
    let mut vendors: Vec<&'static str> = Vec::new();
    for parser in SYSLOG_VENDOR_PARSERS {
        if !parser.vendor.is_empty() && !vendors.contains(&parser.vendor) {
            vendors.push(parser.vendor);
        }
    }
    vendors
}

/// Every pattern the parsers' rules use, for compiling them once.
pub(crate) fn all_rule_patterns() -> Vec<&'static str> {
    let mut patterns = Vec::new();
    for parser in SYSLOG_VENDOR_PARSERS {
        for rule in parser.rules {
            patterns.extend(rule.text);
            for (_, condition) in rule.when {
                if let FieldCondition::Matches(pattern) = condition {
                    patterns.push(*pattern);
                }
            }
        }
    }
    patterns
}
