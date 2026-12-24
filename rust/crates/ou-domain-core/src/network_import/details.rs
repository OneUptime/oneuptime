//! What discovery read about a device, as its `discoveredDetails` keep it: each value with how
//! it was read, who read it and when (Node's `NetworkDeviceDiscoveredDetails` and
//! `DiscoveredDetailsPlan`).
//!
//! A scan's results say things about addresses, and an address can come to belong to another
//! machine: before a scan's values are written onto a device already in the list, what the two
//! say of themselves is compared ([`match_machine`]). Another machine at the address is noted as
//! one, and nothing of it becomes the device's.

use super::hosts::{host_text, DiscoveredHost};
use super::names::{normalize_dns_name, normalize_netbios_name, DeviceNameSource};
use crate::infra_jobs::discovered_inventory::{clean_discovered_text, DiscoveredDetailsPatch};
use crate::network_controller::meraki::normalize_mac;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::js;
use ou_network_events::system_name::normalize_system_name;
use serde_json::{json, Map, Value};
use std::net::IpAddr;
use uuid::Uuid;

/// The longest address a scan's host may have (`MAX_ADDRESS_LENGTH`).
pub const MAX_ADDRESS_LENGTH: usize = 100;
/// The longest a reader's id or name may be.
const MAX_READER_TEXT_LENGTH: usize = 100;

/// What a device says of itself on SNMP (`NETWORK_DEVICE_DISCOVERED_SNMP_FIELDS`).
pub const SNMP_FIELDS: [&str; 5] = [
    "sysName",
    "sysDescr",
    "sysObjectId",
    "sysLocation",
    "sysContact",
];
/// What a scan reads of its hardware (`NETWORK_DEVICE_DISCOVERED_HARDWARE_FIELDS`).
pub const HARDWARE_FIELDS: [&str; 5] = [
    "scannedMacAddress",
    "model",
    "serialNumber",
    "firmwareVersion",
    "softwareVersion",
];
/// Where the scan that last found the device is kept.
const FOUND_BY: &str = "foundBy";
/// Where another machine seen at the device's address is kept.
pub(super) const OTHER_MACHINE: &str = "otherMachine";

/// `normalizeSystemObjectId`: dotted numbers, without the leading dot.
fn normalize_object_id(value: &str) -> Option<String> {
    let text = clean_discovered_text(Some(value), 100)?;
    let oid = text.strip_prefix('.').unwrap_or(&text);
    oid.split('.')
        .all(|arc| !arc.is_empty() && arc.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| oid.to_string())
}

/// `normalizeDiscoveredValue`: `value` as `field` keeps it, or `None` when it is none.
pub fn normalize_discovered_value(field: &str, value: Option<&str>) -> Option<String> {
    let value = value?;
    match field {
        "dnsName" => normalize_dns_name(Some(value)),
        "netbiosName" => normalize_netbios_name(Some(value)),
        "macAddress" | "ownMacAddress" | "scannedMacAddress" => normalize_mac(value),
        "ipAddress" => {
            clean_discovered_text(Some(value), 45).filter(|ip| ip.parse::<IpAddr>().is_ok())
        }
        "sysObjectId" => normalize_object_id(value),
        "sysDescr" => clean_discovered_text(Some(value), 500),
        _ => clean_discovered_text(Some(value), 100),
    }
}

/// A moment as the details keep it (`toISOString`).
pub fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// How a scan reads `field` (`METHOD_BY_FIELD`).
fn scan_method(field: &str) -> &'static str {
    match field {
        "dnsName" => "reverseDns",
        "netbiosName" => "netbios",
        _ => "snmp",
    }
}

/// `buildDiscoveredValue`.
fn discovered_value(
    field: &str,
    value: Option<&str>,
    method: &str,
    reader: &Value,
    read_at: DateTime<Utc>,
) -> Option<Value> {
    let value = normalize_discovered_value(field, value)?;
    Some(json!({
        "value": value,
        "method": method,
        "readBy": reader,
        "readAt": iso(read_at),
    }))
}

/// A reader of discovered values (`readDiscoveryReader`).
fn reader(kind: &str, id: &str, name: Option<&str>) -> Option<Value> {
    let id = clean_discovered_text(Some(id), MAX_READER_TEXT_LENGTH)?;
    let mut reader = Map::new();
    reader.insert("type".to_string(), json!(kind));
    reader.insert("id".to_string(), json!(id));
    if let Some(name) = clean_discovered_text(name, MAX_READER_TEXT_LENGTH) {
        reader.insert("name".to_string(), json!(name));
    }
    Some(Value::Object(reader))
}

/// What a probe read of a device while it polled it, with the probe's id and name.
pub fn polled_value(
    field: &str,
    value: &str,
    (probe_id, probe_name): (Uuid, Option<&str>),
    read_at: DateTime<Utc>,
) -> Option<Value> {
    let method = if field == "ipAddress" { "dns" } else { "snmp" };
    let reader = reader("probe", &probe_id.to_string(), probe_name)?;
    discovered_value(field, Some(value), method, &reader, read_at)
}

/// The scan some details are read by (`DiscoveredDetailsScan`).
#[derive(Debug, Clone, Copy)]
pub struct DetailsScan<'a> {
    /// Its id.
    pub id: Uuid,
    /// The name a person gave it.
    pub name: Option<&'a str>,
    /// What it sweeps: its name when it has none.
    pub cidr: Option<&'a str>,
    /// When it read them.
    pub read_at: Option<DateTime<Utc>>,
}

impl DetailsScan<'_> {
    /// `getScanReader`.
    fn reader(&self) -> Option<Value> {
        let name = self
            .name
            .map(js::trim)
            .filter(|name| !name.is_empty())
            .or(self.cidr);
        reader("discoveryScan", &self.id.to_string(), name)
    }
}

/// What a discovered device's list row says of it, as the details of the device made from it
/// (`buildDiscoveredListEntries`).
pub fn list_entries(
    endpoint_id: &str,
    endpoint_name: &str,
    vendor: Option<&str>,
    client_name: Option<&str>,
    read_at: DateTime<Utc>,
) -> Map<String, Value> {
    let Some(reader) = reader("discoveredDevice", endpoint_id, Some(endpoint_name)) else {
        return Map::new();
    };
    [("vendor", vendor), ("clientName", client_name)]
        .into_iter()
        .filter_map(|(field, value)| {
            discovered_value(field, value, "discoveredDeviceList", &reader, read_at)
                .map(|entry| (field.to_string(), entry))
        })
        .collect()
}

/// What a scan found at one address (`DiscoveredAddressFindings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressFindings {
    /// Whether it answered SNMP.
    pub answered_snmp: bool,
    /// What it said of itself.
    pub snmp: Vec<(&'static str, String)>,
    /// What it said of its hardware.
    pub hardware: Vec<(&'static str, String)>,
    /// What DNS calls the address.
    pub dns_name: Option<String>,
    /// What it calls itself on NetBIOS.
    pub netbios_name: Option<String>,
}

impl AddressFindings {
    fn snmp_value(&self, field: &str) -> Option<&str> {
        self.snmp
            .iter()
            .find(|(name, _)| *name == field)
            .map(|(_, value)| value.as_str())
    }
}

fn values_of(host: &DiscoveredHost, fields: [&'static str; 5]) -> Vec<(&'static str, String)> {
    fields
        .into_iter()
        .filter_map(|field| {
            normalize_discovered_value(field, host_text(host, field)).map(|value| (field, value))
        })
        .collect()
}

/// `getDiscoveredAddressFindings`: by address, in the order the scan found them. Of two answers
/// at one address the fuller SNMP one is kept.
pub fn address_findings(hosts: &[DiscoveredHost]) -> Vec<(String, AddressFindings)> {
    let mut findings: Vec<(String, AddressFindings)> = Vec::new();
    for host in hosts {
        let address = host_text(host, "ipAddress").unwrap_or_default();
        if address.is_empty() || js::length(address) > MAX_ADDRESS_LENGTH {
            continue;
        }
        let at = match findings.iter().position(|(known, _)| known == address) {
            Some(at) => at,
            None => {
                findings.push((address.to_string(), AddressFindings::default()));
                findings.len() - 1
            }
        };
        let Some((_, current)) = findings.get_mut(at) else {
            continue;
        };
        let snmp = values_of(host, SNMP_FIELDS);
        if host.get("snmpReachable") != Some(&Value::Bool(false)) && snmp.len() > current.snmp.len()
        {
            current.snmp = snmp;
            current.hardware = values_of(host, HARDWARE_FIELDS);
            current.answered_snmp = true;
        }
        if current.dns_name.is_none() {
            current.dns_name = normalize_dns_name(host_text(host, "dnsHostname"));
        }
        if current.netbios_name.is_none() {
            current.netbios_name = normalize_netbios_name(host_text(host, "netbiosName"));
        }
    }
    findings
}

/// `buildFoundMachineEntries`.
fn found_entries(
    found: &AddressFindings,
    reader: &Value,
    read_at: DateTime<Utc>,
) -> Map<String, Value> {
    let mut set = Map::new();
    let names = [
        ("dnsName", found.dns_name.as_deref()),
        ("netbiosName", found.netbios_name.as_deref()),
    ];
    let values = found
        .snmp
        .iter()
        .chain(&found.hardware)
        .map(|(field, value)| (*field, Some(value.as_str())))
        .chain(names);
    for (field, value) in values {
        if let Some(entry) = discovered_value(field, value, scan_method(field), reader, read_at) {
            set.insert(field.to_string(), entry);
        }
    }
    set.insert(
        FOUND_BY.to_string(),
        json!({ "readBy": reader, "readAt": iso(read_at) }),
    );
    set
}

/// What a device made from `host` is made with (`buildDiscoveredDetailsForImport`).
pub fn details_for_import(
    host: &DiscoveredHost,
    scan: &DetailsScan<'_>,
) -> Option<Map<String, Value>> {
    let (reader, read_at) = (scan.reader()?, scan.read_at?);
    let found = address_findings(std::slice::from_ref(host))
        .into_iter()
        .next()?
        .1;
    Some(found_entries(&found, &reader, read_at))
}

/// A device at an address a scan found something at (`DiscoveredDetailsDeviceRow`).
#[derive(Debug, Clone, Default)]
pub struct DeviceAtAddress {
    /// The device.
    pub id: Uuid,
    /// Its address.
    pub hostname: String,
    /// What its last poll called it.
    pub sys_name: Option<String>,
    /// What its last poll said it is.
    pub sys_object_id: Option<String>,
    /// Its DNS name.
    pub dns_name: Option<String>,
    /// The name discovery gave it.
    pub discovered_name: Option<String>,
    /// Where that came from.
    pub discovered_name_source: Option<String>,
    /// What discovery read of it so far.
    pub discovered_details: Option<Value>,
}

/// Whether what a scan found at a device's address is the device (`DiscoveredMachineMatch`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MachineMatch {
    /// It says of itself what the device does.
    Same,
    /// Nothing tells them apart but the address they share.
    AddressOnly,
    /// The device has a DNS name and the scan read none.
    Unverified,
    /// It is another machine.
    Other,
}

/// Whether two DNS names are one: alike, or the device's the other's first label
/// (`isSameDnsName`).
pub fn is_same_dns_name(device: &str, found: &str) -> bool {
    let comparable = |name: &str| {
        let name = js::trim(name);
        name.strip_suffix('.').unwrap_or(name).to_lowercase()
    };
    let (expected, found) = (comparable(device), comparable(found));
    expected == found
        || (!expected.contains('.') && found.split('.').next() == Some(expected.as_str()))
}

/// `matchDiscoveredMachine`.
pub fn match_machine(device: &DeviceAtAddress, found: &AddressFindings) -> MachineMatch {
    let source = DeviceNameSource::read(device.discovered_name_source.as_deref().map(js::trim));
    let named_by = |wanted: DeviceNameSource| {
        (source == Some(wanted))
            .then_some(device.discovered_name.as_deref())
            .flatten()
    };
    let pairs = [
        (
            normalize_discovered_value("sysObjectId", device.sys_object_id.as_deref()),
            found.snmp_value("sysObjectId").map(str::to_string),
        ),
        (
            normalize_system_name(device.sys_name.as_deref())
                .or_else(|| normalize_system_name(named_by(DeviceNameSource::SystemName))),
            normalize_system_name(found.snmp_value("sysName")),
        ),
        (
            normalize_netbios_name(named_by(DeviceNameSource::NetbiosName)),
            found.netbios_name.clone(),
        ),
    ];
    let mut compared = false;
    for (device_value, found_value) in pairs {
        let (Some(device_value), Some(found_value)) = (device_value, found_value) else {
            continue;
        };
        compared = true;
        if js::trim(&device_value).to_lowercase() != js::trim(&found_value).to_lowercase() {
            return MachineMatch::Other;
        }
    }
    if compared {
        return MachineMatch::Same;
    }
    let dns_name = normalize_dns_name(device.dns_name.as_deref())
        .or_else(|| normalize_dns_name(named_by(DeviceNameSource::DnsName)));
    match (dns_name, &found.dns_name) {
        (None, _) => MachineMatch::AddressOnly,
        (Some(_), None) => MachineMatch::Unverified,
        (Some(device), Some(found)) if is_same_dns_name(&device, found) => MachineMatch::Same,
        (Some(_), Some(_)) => MachineMatch::Other,
    }
}

/// When the stored details say `key` was read.
pub fn read_time(details: Option<&Value>, key: &str) -> Option<i64> {
    let at = details?.get(key)?.get("readAt")?.as_str()?;
    DateTime::parse_from_rfc3339(js::trim(at))
        .ok()
        .map(|at| at.timestamp_millis())
}

/// What a scan's findings change in the details of the devices at their addresses
/// (`planDiscoveredDetails`). Nothing older replaces anything newer.
pub fn plan_details(
    scan: &DetailsScan<'_>,
    findings: &[(String, AddressFindings)],
    devices: &[DeviceAtAddress],
) -> Vec<DiscoveredDetailsPatch> {
    let (Some(reader), Some(read_at)) = (scan.reader(), scan.read_at) else {
        return Vec::new();
    };
    let read_at_ms = read_at.timestamp_millis();
    let mut patches: Vec<DiscoveredDetailsPatch> = Vec::new();
    let mut seen: Vec<Uuid> = Vec::new();
    for device in devices {
        let Some((_, found)) = findings
            .iter()
            .find(|(address, _)| address == js::trim(&device.hostname))
        else {
            continue;
        };
        if seen.contains(&device.id) {
            continue;
        }
        seen.push(device.id);
        let stored = device.discovered_details.as_ref();
        let is_not_older =
            |key: &str| read_time(stored, key).is_none_or(|recorded| recorded <= read_at_ms);
        let (set, unset) = match match_machine(device, found) {
            MachineMatch::Unverified => continue,
            MachineMatch::Other => {
                if read_time(stored, FOUND_BY).is_some_and(|found_at| found_at > read_at_ms) {
                    continue;
                }
                let mut note = Map::new();
                note.insert("readBy".to_string(), reader.clone());
                note.insert("readAt".to_string(), json!(iso(read_at)));
                let said = [
                    ("sysName", found.snmp_value("sysName")),
                    ("sysObjectId", found.snmp_value("sysObjectId")),
                    ("dnsName", found.dns_name.as_deref()),
                    ("netbiosName", found.netbios_name.as_deref()),
                ];
                for (field, value) in said {
                    if let Some(value) = value {
                        note.insert(field.to_string(), json!(value));
                    }
                }
                let mut set = Map::new();
                set.insert(OTHER_MACHINE.to_string(), Value::Object(note));
                (set, Vec::new())
            }
            MachineMatch::Same | MachineMatch::AddressOnly => {
                let set = found_entries(found, &reader, read_at);
                let mut unset = vec![OTHER_MACHINE.to_string()];
                if found.answered_snmp {
                    unset.extend(
                        SNMP_FIELDS
                            .iter()
                            .filter(|field| !set.contains_key(**field))
                            .map(|field| field.to_string()),
                    );
                }
                (set, unset)
            }
        };
        let set: Map<String, Value> = set
            .into_iter()
            .filter(|(key, _)| is_not_older(key))
            .collect();
        let unset: Vec<String> = unset.into_iter().filter(|key| is_not_older(key)).collect();
        if !set.is_empty() || !unset.is_empty() {
            patches.push(DiscoveredDetailsPatch {
                device_id: device.id,
                set,
                unset,
            });
        }
    }
    patches
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::network_import::hosts::normalize_hosts;

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_790_000_000 + seconds, 0).unwrap_or_default()
    }

    fn scan(read_at: DateTime<Utc>) -> DetailsScan<'static> {
        DetailsScan {
            id: Uuid::from_u128(5),
            name: Some(" Store 12 "),
            cidr: Some("10.0.0.0/24"),
            read_at: Some(read_at),
        }
    }

    fn device(details: Option<Value>) -> DeviceAtAddress {
        DeviceAtAddress {
            id: Uuid::from_u128(1),
            hostname: "10.0.0.9".to_string(),
            sys_name: Some("core-1".to_string()),
            discovered_details: details,
            ..DeviceAtAddress::default()
        }
    }

    #[test]
    fn a_scan_writes_what_it_read_with_who_read_it_and_when() {
        let hosts = normalize_hosts(&json!([{
            "ipAddress": "10.0.0.9", "sysName": "core-1", "sysDescr": "IOS\n 17",
            "sysObjectId": ".1.3.6.1.4.1.9.1.1", "model": "C9300", "snmpReachable": true
        }]));
        let patches = plan_details(&scan(at(0)), &address_findings(&hosts), &[device(None)]);
        assert_eq!(patches.len(), 1);
        let set = &patches[0].set;
        assert_eq!(
            set.get("sysDescr"),
            Some(&json!({
                "value": "IOS 17", "method": "snmp", "readAt": iso(at(0)),
                "readBy": { "type": "discoveryScan", "id": Uuid::from_u128(5).to_string(), "name": "Store 12" }
            }))
        );
        assert_eq!(set["sysObjectId"]["value"], json!("1.3.6.1.4.1.9.1.1"));
        assert_eq!(set["model"]["value"], json!("C9300"));
        assert!(set.contains_key(FOUND_BY));
        // The device answered SNMP and did not say where it is: what it said before goes.
        assert_eq!(
            patches[0].unset,
            ["otherMachine", "sysLocation", "sysContact"]
        );
    }

    #[test]
    fn another_machine_at_the_address_is_noted_and_changes_nothing_else() {
        let hosts = normalize_hosts(&json!([{
            "ipAddress": "10.0.0.9", "sysName": "camera-3", "snmpReachable": true
        }]));
        let findings = address_findings(&hosts);
        let patches = plan_details(&scan(at(0)), &findings, &[device(None)]);
        assert_eq!(patches.len(), 1);
        assert_eq!(patches[0].set.keys().collect::<Vec<_>>(), ["otherMachine"]);
        assert_eq!(patches[0].set[OTHER_MACHINE]["sysName"], json!("camera-3"));
        // A newer scan found the device there.
        let newer = json!({ "foundBy": { "readAt": iso(at(60)) } });
        assert!(plan_details(&scan(at(0)), &findings, &[device(Some(newer))]).is_empty());
    }

    #[test]
    fn a_device_known_by_its_dns_name_is_matched_by_it() {
        let found = |dns: Option<&str>| AddressFindings {
            dns_name: dns.map(str::to_string),
            ..AddressFindings::default()
        };
        let mut device = device(None);
        device.sys_name = None;
        assert_eq!(
            match_machine(&device, &found(None)),
            MachineMatch::AddressOnly
        );
        device.discovered_name = Some("ap-7.example.com".to_string());
        device.discovered_name_source = Some("dns-name".to_string());
        assert_eq!(
            match_machine(&device, &found(None)),
            MachineMatch::Unverified
        );
        assert_eq!(
            match_machine(&device, &found(Some("AP-7.example.com"))),
            MachineMatch::Same
        );
        assert_eq!(
            match_machine(&device, &found(Some("ap-8.example.com"))),
            MachineMatch::Other
        );
        device.dns_name = Some("ap-8".to_string());
        assert_eq!(
            match_machine(&device, &found(Some("ap-8.example.com"))),
            MachineMatch::Same
        );
    }
}
