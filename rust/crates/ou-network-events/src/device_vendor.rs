//! Who made a network device, in the words the syslog parsers read: Node's
//! `SyslogDeviceMatcher.getVendorText`, and the maker a device's sysObjectID belongs to
//! (`SnmpVendorTemplateUtil.getVendorName` of
//! `packages/Common/Types/Monitor/SnmpMonitor/SnmpVendorTemplate.ts`).
//!
//! Three syslog formats have no mark of their own: RouterOS lines without topics, Cambium
//! Enterprise Wi-Fi lines without their mnemonic, and AOS-Switch Event Log lines without the
//! event number. A parser can read such a line only when it knows which maker's device sent it,
//! so once a line is matched to a device, it is read again with the device's vendor text
//! ([`crate::syslog::normalizer::normalize`]'s `device_vendor`).

use crate::text::{is_js_whitespace, js_prefix, js_trim};
use regex_automata::meta::Regex;
use std::sync::LazyLock;

/// How much of a device's vendor text is kept for the parsers, in UTF-16 code units
/// (`MAX_VENDOR_TEXT_LENGTH`).
pub const MAX_DEVICE_VENDOR_TEXT_LENGTH: usize = 512;

/// The arc every private enterprise's sysObjectIDs sit under.
const ENTERPRISES_ARC: &str = "1.3.6.1.4.1.";

/// IANA private-enterprise numbers and the makers they name (`ENTERPRISE_VENDOR_NAMES`), for
/// the makers that show up on monitored networks. Not exhaustive by design: a number not listed
/// names no maker.
const ENTERPRISE_VENDOR_NAMES: &[(u64, &str)] = &[
    (9, "Cisco"),
    (11, "HPE"),
    (43, "3Com"),
    (171, "D-Link"),
    (207, "Allied Telesis"),
    (674, "Dell"),
    (1588, "Brocade"),
    (1916, "Extreme Networks"),
    (2011, "Huawei"),
    // Avaya/Nortel's RAPID-CITY arc, reported by older VSP / VOSS switches.
    (2272, "Extreme Networks"),
    (2604, "Sophos"),
    (2021, "Net-SNMP"),
    (2636, "Juniper"),
    (3224, "NetScreen"),
    (3375, "F5"),
    // Ubiquiti EdgeSwitch firmware (Broadcom FASTPATH based) reports this arc.
    (4413, "Broadcom"),
    (4526, "Netgear"),
    (6027, "Force10"),
    (6486, "Alcatel-Lucent"),
    (6574, "Synology"),
    (8072, "Net-SNMP"),
    (9303, "PacketFront"),
    (10002, "Frogfoot"),
    (11863, "TP-Link"),
    (12325, "pfSense"),
    (12356, "Fortinet"),
    // Cyberoam, the arc Sophos firewalls reported before SFOS v18.
    (21067, "Sophos"),
    (14823, "Aruba"),
    (14988, "MikroTik"),
    (17163, "Riverbed"),
    (17713, "Cambium Networks"),
    (22610, "Vyatta"),
    (24681, "QNAP"),
    (25461, "Palo Alto Networks"),
    (25506, "H3C"),
    (26543, "Yamaha"),
    // Aerohive's arc, which Extreme's IQ Engine (HiveOS) access points report.
    (26928, "Extreme Networks"),
    // Meraki's arc: MX appliances, MS switches and MR access points polled locally answer with
    // it, and implement no ENTITY-MIB that could name their maker instead.
    (29671, "Cisco Meraki"),
    (30065, "Arista"),
    (35098, "PICA8"),
    (41112, "Ubiquiti"),
    (47196, "OPNsense"),
];

/// Net-SNMP's enterprise number: older UniFi firmware answers with its Linux arc.
const NET_SNMP_ENTERPRISE: u64 = 8072;
/// HIPATH-WIRELESS-PRODUCTS: the wireless controllers Extreme took over from Enterasys, still
/// under Siemens' enterprise number (ExtremeCloud IQ Controller, ExtremeWireless).
const EXTREME_WIRELESS_CONTROLLER_ARC: &str = "1.3.6.1.4.1.4329.15";

/// A UniFi access point's sysDescr: its model, then its firmware version - "UAP-nanoHD
/// 6.0.21.13673", "U6-Pro 6.6.50.15098", "E7 *21" (`UNIFI_ACCESS_POINT_SYS_DESCR`). The version
/// is required, so a host whose description merely starts with "UK" is not taken for one.
static UNIFI_ACCESS_POINT_SYS_DESCR: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^(?:UAP|U6|U7|UK|U-LTE|E7)[A-Za-z0-9+\-]* +[0-9*]").ok());

/// A sysObjectID as Node compared it (`SnmpOidListUtil.normalizeOid`): trimmed, without one
/// leading dot.
pub(crate) fn normalize_oid(oid: &str) -> &str {
    let trimmed = js_trim(oid);
    trimmed.strip_prefix('.').unwrap_or(trimmed)
}

/// `parseInt(text, 10)` for a number that can name an enterprise: white space first is
/// skipped, then a sign, then the digits up to the first that is none. `None` where JavaScript
/// has `NaN`, and for a negative number or one past `u64`, which no enterprise has.
fn parse_enterprise_number(text: &str) -> Option<u64> {
    let text = text.trim_start_matches(is_js_whitespace);
    let (is_negative, unsigned) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = unsigned
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(unsigned.len());
    let digits = unsigned.get(..end).unwrap_or("");
    if digits.is_empty() || is_negative {
        return None;
    }
    digits.parse().ok()
}

/// The IANA private-enterprise number of a sysObjectID (`1.3.6.1.4.1.<enterprise>...`, with or
/// without a leading dot), as Node read it (`getEnterpriseNumber`); `None` for an OID outside
/// the enterprises arc, such as the mib-2 values some appliances report.
pub fn enterprise_number(sys_object_id: Option<&str>) -> Option<u64> {
    let normalized = normalize_oid(sys_object_id?);
    let after_arc = normalized.strip_prefix(ENTERPRISES_ARC)?;
    parse_enterprise_number(after_arc.split('.').next().unwrap_or(""))
}

/// The maker an enterprise number names (`getVendorNameBySysObjectId`).
fn vendor_name_by_sys_object_id(sys_object_id: Option<&str>) -> Option<&'static str> {
    let enterprise = enterprise_number(sys_object_id)?;
    ENTERPRISE_VENDOR_NAMES
        .iter()
        .find(|(number, _)| *number == enterprise)
        .map(|(_, name)| *name)
}

/// The maker a device rule names, when the device's enterprise number says something else, or
/// nothing (the `vendorName` of Node's `DEVICE_TEMPLATE_RULES`).
///
/// Node took the first rule a device matched, and only that rule's maker. Its other rules choose
/// a template without naming a maker (Brocade Fabric OS, Cisco MDS, Extreme Fabric Engine,
/// Cambium, UniFi access points on Ubiquiti's own arc, Aruba, IQ Engine), and each is of an
/// enterprise neither rule here is, so a device either rule here matches matched no rule before
/// it, and these two give Node's answer.
fn rule_vendor_name(sys_object_id: Option<&str>, sys_descr: Option<&str>) -> Option<&'static str> {
    let sys_object_id = normalize_oid(sys_object_id.unwrap_or(""));
    let enterprise = enterprise_number(Some(sys_object_id))?;
    let sys_descr = sys_descr.unwrap_or("");

    // UniFi access points that answer with Net-SNMP's Linux arc (1.3.6.1.4.1.8072.3.2.10):
    // only the sysDescr says it is an access point rather than any other Linux host.
    if enterprise == NET_SNMP_ENTERPRISE
        && UNIFI_ACCESS_POINT_SYS_DESCR
            .as_ref()
            .is_some_and(|pattern| pattern.is_match(sys_descr))
    {
        return Some("Ubiquiti");
    }

    let is_under_extreme_wireless = sys_object_id == EXTREME_WIRELESS_CONTROLLER_ARC
        || sys_object_id
            .strip_prefix(EXTREME_WIRELESS_CONTROLLER_ARC)
            .is_some_and(|rest| rest.starts_with('.'));
    if is_under_extreme_wireless {
        return Some("Extreme Networks");
    }
    None
}

/// Who makes a device, from its sysObjectID and sysDescr (`SnmpVendorTemplateUtil.getVendorName`):
/// the maker a device rule names when one matches (a UniFi access point answering with
/// Net-SNMP's arc is Ubiquiti's), otherwise the enterprise number's.
pub fn snmp_vendor_name(
    sys_object_id: Option<&str>,
    sys_descr: Option<&str>,
) -> Option<&'static str> {
    rule_vendor_name(sys_object_id, sys_descr)
        .or_else(|| vendor_name_by_sys_object_id(sys_object_id))
}

/// Everything that says who made a device, handed to the syslog parsers as the device's vendor
/// (`SyslogDeviceMatcher.getVendorText`): its Vendor, the maker its sysObjectID belongs to, and
/// its system description - each trimmed, each once, joined by a space, and at most
/// [`MAX_DEVICE_VENDOR_TEXT_LENGTH`] UTF-16 code units. Empty when nothing says.
pub fn device_vendor_text(
    vendor: Option<&str>,
    sys_object_id: Option<&str>,
    sys_descr: Option<&str>,
) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(3);
    for part in [
        vendor,
        snmp_vendor_name(sys_object_id, sys_descr),
        sys_descr,
    ] {
        let text = js_trim(part.unwrap_or(""));
        if !text.is_empty() && !parts.contains(&text) {
            parts.push(text);
        }
    }
    js_prefix(&parts.join(" "), MAX_DEVICE_VENDOR_TEXT_LENGTH).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::syslog::catalog::SYSLOG_VENDOR_PARSERS;
    use crate::syslog::vendor::is_vendor_of_parser;

    #[test]
    fn the_unifi_pattern_compiles() {
        assert!(UNIFI_ACCESS_POINT_SYS_DESCR.is_some());
    }

    #[test]
    fn an_enterprise_number_is_read_as_parse_int_reads_it() {
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.14988.1")), Some(14988));
        assert_eq!(enterprise_number(Some(" .1.3.6.1.4.1.9.1.1208 ")), Some(9));
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.9abc.1")), Some(9));
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1. 9.1")), Some(9));
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.+9.1")), Some(9));
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.0009")), Some(9));
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.-9.1")), None);
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1.")), None);
        assert_eq!(enterprise_number(Some("1.3.6.1.4.1")), None);
        assert_eq!(enterprise_number(Some("..1.3.6.1.4.1.9")), None);
        assert_eq!(enterprise_number(Some("1.3.6.1.2.1.1")), None);
        assert_eq!(
            enterprise_number(Some("1.3.6.1.4.1.99999999999999999999.1")),
            None
        );
        assert_eq!(enterprise_number(None), None);
    }

    #[test]
    fn a_rule_names_a_maker_its_enterprise_number_does_not() {
        let unifi = Some("UAP-nanoHD 6.0.21.13673");
        assert_eq!(
            snmp_vendor_name(Some("1.3.6.1.4.1.8072.3.2.10"), unifi),
            Some("Ubiquiti")
        );
        // Any other Linux host on Net-SNMP's arc is Net-SNMP's.
        assert_eq!(
            snmp_vendor_name(Some("1.3.6.1.4.1.8072.3.2.10"), Some("UAP-AC-Pro")),
            Some("Net-SNMP")
        );
        assert_eq!(
            snmp_vendor_name(Some("1.3.6.1.4.1.4329.15.1.1"), None),
            Some("Extreme Networks")
        );
        assert_eq!(snmp_vendor_name(Some("1.3.6.1.4.1.4329.150"), None), None);
        assert_eq!(snmp_vendor_name(Some("1.3.6.1.4.1.4329.1"), None), None);
        // A sysDescr alone names nobody.
        assert_eq!(snmp_vendor_name(None, unifi), None);
    }

    #[test]
    fn the_vendor_text_is_each_part_once_and_bounded() {
        assert_eq!(
            device_vendor_text(
                Some("  MikroTik  "),
                Some("1.3.6.1.4.1.14988.1"),
                Some("RouterOS RB4011iGS+")
            ),
            "MikroTik RouterOS RB4011iGS+"
        );
        assert_eq!(
            device_vendor_text(None, Some("1.3.6.1.4.1.17713.22.1"), Some("cnPilot E400")),
            "Cambium Networks cnPilot E400"
        );
        assert_eq!(device_vendor_text(Some(" "), Some(""), Some("\t")), "");
        assert_eq!(device_vendor_text(None, None, None), "");
        let description = "x".repeat(600);
        let long = device_vendor_text(Some("Acme"), None, Some(description.as_str()));
        assert_eq!(long.len(), MAX_DEVICE_VENDOR_TEXT_LENGTH);
        assert!(long.starts_with("Acme xxx"));
    }

    #[test]
    fn a_maker_the_sys_object_id_names_is_one_a_parser_knows() {
        // The makers of the three formats with no mark of their own, by their numbers alone.
        for (sys_object_id, parser_id) in [
            ("1.3.6.1.4.1.14988.1", "mikrotik-routeros"),
            ("1.3.6.1.4.1.17713.22.1", "cambium-enterprise-wifi"),
            ("1.3.6.1.4.1.11.2.3.7.11.181", "aruba-aos-switch"),
        ] {
            let text = device_vendor_text(None, Some(sys_object_id), None);
            let parser = SYSLOG_VENDOR_PARSERS
                .iter()
                .find(|parser| parser.id.as_str() == parser_id);
            assert!(
                parser.is_some_and(|parser| is_vendor_of_parser(parser, Some(text.as_str()))),
                "{sys_object_id} -> {text:?} should be {parser_id}'s maker"
            );
        }
    }
}
