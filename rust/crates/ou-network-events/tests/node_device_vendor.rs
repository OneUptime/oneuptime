//! Who made a network device, held to Node's answers.
//!
//! `tests/fixtures/node_device_vendor.json` was written by running Node's own code:
//! `SnmpVendorTemplateUtil.getVendorName` (`packages/Common/Types/Monitor/SnmpMonitor/
//! SnmpVendorTemplate.ts`, unchanged since the last Node server, 9d77202ce4e) over every
//! enterprise number it names, sysObjectIDs written oddly, and devices its rules tell apart; and
//! `SyslogDeviceMatcher.getVendorText`'s body (from 9d77202ce4e) over devices with and without
//! each part. Where Node's 512-unit cut fell inside a character of two UTF-16 units, the half it
//! kept is left out of the fixture, as no text can hold it.

use ou_network_events::device_vendor::{device_vendor_text, snmp_vendor_name};
use serde_json::Value;

const FIXTURE: &str = include_str!("fixtures/node_device_vendor.json");

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

#[test]
fn every_sys_object_id_names_the_maker_node_named() -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let cases = fixture["vendorNames"]
        .as_array()
        .ok_or("the fixture has no vendorNames")?;
    assert!(cases.len() > 150, "{} cases", cases.len());
    let mut mismatches = Vec::new();
    for case in cases {
        let found = snmp_vendor_name(text(case, "sysObjectId"), text(case, "sysDescr"));
        if found != text(case, "vendorName") {
            mismatches.push(format!("{case} -> {found:?}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    Ok(())
}

#[test]
fn every_device_has_the_vendor_text_node_gave_it() -> Result<(), Box<dyn std::error::Error>> {
    let fixture: Value = serde_json::from_str(FIXTURE)?;
    let devices = fixture["vendorTexts"]
        .as_array()
        .ok_or("the fixture has no vendorTexts")?;
    assert!(devices.len() > 15, "{} devices", devices.len());
    let mut mismatches = Vec::new();
    for device in devices {
        let found = device_vendor_text(
            text(device, "vendor"),
            text(device, "sysObjectId"),
            text(device, "sysDescr"),
        );
        if Some(found.as_str()) != text(device, "vendorText") {
            mismatches.push(format!("{device} -> {found:?}"));
        }
    }
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    Ok(())
}
