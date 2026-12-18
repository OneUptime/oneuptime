//! Who made a device, from what it answers on SNMP (`SnmpVendorTemplateUtil.getVendorName`):
//! the enterprise number of its `sysObjectID`, and the device families whose number names
//! someone else.

use ou_model_hooks::js;

/// Who an enterprise number is registered to (`ENTERPRISE_VENDOR_NAMES`).
const ENTERPRISE_VENDORS: &[(u64, &str)] = &[
    (9, "Cisco"),
    (11, "HPE"),
    (43, "3Com"),
    (171, "D-Link"),
    (207, "Allied Telesis"),
    (674, "Dell"),
    (1588, "Brocade"),
    (1916, "Extreme Networks"),
    (2011, "Huawei"),
    (2021, "Net-SNMP"),
    (2272, "Extreme Networks"),
    (2604, "Sophos"),
    (2636, "Juniper"),
    (3224, "NetScreen"),
    (3375, "F5"),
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
    (14823, "Aruba"),
    (14988, "MikroTik"),
    (17163, "Riverbed"),
    (17713, "Cambium Networks"),
    (21067, "Sophos"),
    (22610, "Vyatta"),
    (24681, "QNAP"),
    (25461, "Palo Alto Networks"),
    (25506, "H3C"),
    (26543, "Yamaha"),
    (26928, "Extreme Networks"),
    (29671, "Cisco Meraki"),
    (30065, "Arista"),
    (35098, "PICA8"),
    (41112, "Ubiquiti"),
    (47196, "OPNsense"),
];

/// The arc Extreme's wireless controllers answer, under Siemens' number.
const EXTREME_WIRELESS_CONTROLLER_ARC: &str = "1.3.6.1.4.1.4329.15";

/// A UniFi access point's `sysDescr`: its model, then its firmware version
/// (`UNIFI_ACCESS_POINT_SYS_DESCR`).
fn describes_unifi_access_point(sys_descr: &str) -> bool {
    ["UAP", "U6", "U7", "UK", "U-LTE", "E7"]
        .iter()
        .filter_map(|model| sys_descr.strip_prefix(model))
        .any(|rest| {
            let after_model = rest
                .trim_start_matches(|c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-'));
            let version = after_model.trim_start_matches(' ');
            version.len() < after_model.len()
                && version.starts_with(|c: char| c.is_ascii_digit() || c == '*')
        })
}

/// The enterprise number of an object identifier (`getEnterpriseNumber`).
fn enterprise_number(oid: &str) -> Option<u64> {
    let digits: String = oid
        .strip_prefix("1.3.6.1.4.1.")?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// `SnmpVendorTemplateUtil.getVendorName`.
pub fn vendor_name(sys_object_id: Option<&str>, sys_descr: Option<&str>) -> Option<&'static str> {
    let trimmed = js::trim(sys_object_id?);
    let oid = trimmed.strip_prefix('.').unwrap_or(trimmed);
    let enterprise = enterprise_number(oid)?;
    if enterprise == 8072 && describes_unifi_access_point(sys_descr.unwrap_or_default()) {
        return Some("Ubiquiti");
    }
    if oid == EXTREME_WIRELESS_CONTROLLER_ARC
        || oid.starts_with(&format!("{EXTREME_WIRELESS_CONTROLLER_ARC}."))
    {
        return Some("Extreme Networks");
    }
    ENTERPRISE_VENDORS
        .iter()
        .find(|(number, _)| *number == enterprise)
        .map(|(_, vendor)| *vendor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_maker_is_read_from_what_the_device_answers() {
        assert_eq!(
            vendor_name(Some(".1.3.6.1.4.1.9.1.1208"), None),
            Some("Cisco")
        );
        assert_eq!(vendor_name(Some("1.3.6.1.4.1.94.1"), None), None);
        assert_eq!(vendor_name(Some("1.3.6.1.2.1.1"), None), None);
        assert_eq!(vendor_name(None, Some("Cisco IOS")), None);
        assert_eq!(
            vendor_name(
                Some("1.3.6.1.4.1.8072.3.2.10"),
                Some("Linux store-nas 5.10")
            ),
            Some("Net-SNMP")
        );
        assert_eq!(
            vendor_name(Some("1.3.6.1.4.1.8072.3.2.10"), Some("U6-Lite 6.5.28")),
            Some("Ubiquiti")
        );
        assert_eq!(
            vendor_name(Some("1.3.6.1.4.1.4329.15.1.1"), None),
            Some("Extreme Networks")
        );
    }
}
