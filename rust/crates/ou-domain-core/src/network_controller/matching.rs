//! Which of the project's devices each of a controller's devices is, and which it could be added
//! as: what the read and Add Devices both go by (Node's
//! `NetworkControllerInventory.matchControllerDevices` and
//! `NetworkControllerDeviceAdd.judgeControllerDevices`).

use super::meraki::{
    normalize_mac, substring_utf16, ControllerDevice, NETWORK_CONTROLLER_PRODUCT_TYPES,
};
use crate::infra_jobs::discovered_inventory::clean_discovered_text;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_network_events::system_name::normalize_system_name;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use uuid::Uuid;

/// The kinds of device an ask may add (`ADDABLE_CONTROLLER_PRODUCT_TYPES`), in this order.
pub const ADDABLE_CONTROLLER_PRODUCT_TYPES: [&str; 7] = [
    "switch",
    "wireless",
    "appliance",
    "cellularGateway",
    "wirelessController",
    "campusGateway",
    "camera",
];

/// A serial number as two of them are compared.
pub fn to_serial_key(text: &str) -> String {
    text.trim().to_uppercase()
}

/// A name as two of them are compared.
pub fn to_name_key(text: &str) -> String {
    text.trim().to_lowercase()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Candidates read, at most (`MAX_INVENTORY_CANDIDATES`).
pub const MAX_INVENTORY_CANDIDATES: i64 = 50_000;
/// The MACs a box's block holds (`MAC_BLOCK_SIZE`).
const MAC_BLOCK_SIZE: u64 = 64;

/// A network device here a controller's device may be (`ControllerInventoryCandidate`).
#[derive(Debug, Clone, Default)]
pub struct InventoryCandidate {
    /// Its id.
    pub id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its address.
    pub hostname: Option<String>,
    /// Its serial number.
    pub serial_number: Option<String>,
    /// Its MAC.
    pub mac_address: Option<String>,
    /// Its system name.
    pub sys_name: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
    /// What discovery read about it.
    pub discovered_details: Option<Value>,
    /// When a person last asked to refresh it.
    pub refresh_requested_at: Option<DateTime<Utc>>,
    /// Its site.
    pub site_id: Option<Uuid>,
}

/// How a device here was told to be a controller's (`ControllerMatchRule`), the surest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRule {
    /// They have the same serial number.
    SerialNumber,
    /// They have the same MAC.
    MacAddress,
    /// They have the same address and name, each the only one.
    AddressAndName,
    /// They have the same name, the only one, and a MAC of the box.
    NameAndMacBlock,
}

/// The controller's device a device here is (`ControllerInventoryMatch`).
#[derive(Debug, Clone, Copy)]
pub struct DeviceMatch<'a> {
    /// The controller's device.
    pub device: &'a ControllerDevice,
    /// How it was told.
    pub rule: MatchRule,
}

/// The discovered value of `field` (`readNetworkDeviceDiscoveredDetails`).
pub(super) fn discovered_value(details: Option<&Value>, field: &str) -> Option<String> {
    let value = details?.get(field)?.get("value")?.as_str()?;
    clean_discovered_text(Some(value), 255)
}

fn discovered_mac(details: Option<&Value>, field: &str) -> String {
    discovered_value(details, field)
        .and_then(|mac| normalize_mac(&mac))
        .unwrap_or_default()
}

struct CandidateIdentity {
    serial: String,
    macs: Vec<String>,
    own_mac: String,
    names: HashSet<String>,
    address: String,
}

/// `identityOf`.
fn identity_of(candidate: &InventoryCandidate) -> CandidateIdentity {
    let details = candidate.discovered_details.as_ref();
    let mut macs = Vec::new();
    for mac in [
        candidate
            .mac_address
            .as_deref()
            .and_then(normalize_mac)
            .unwrap_or_default(),
        discovered_mac(details, "macAddress"),
    ] {
        if !mac.is_empty() && !macs.contains(&mac) {
            macs.push(mac);
        }
    }
    let mut names = HashSet::new();
    for name in [
        candidate.name.clone().unwrap_or_default(),
        normalize_system_name(candidate.sys_name.as_deref()).unwrap_or_default(),
        discovered_value(details, "sysName").unwrap_or_default(),
    ] {
        let key = to_name_key(&name);
        if !key.is_empty() {
            names.insert(key);
        }
    }
    let address = candidate
        .hostname
        .as_deref()
        .unwrap_or("")
        .trim()
        .to_string();
    let own_mac = Some(discovered_mac(details, "ownMacAddress"))
        .filter(|mac| !mac.is_empty())
        .unwrap_or_else(|| discovered_mac(details, "scannedMacAddress"));
    CandidateIdentity {
        serial: to_serial_key(candidate.serial_number.as_deref().unwrap_or("")),
        macs,
        own_mac,
        names,
        address: if address.parse::<IpAddr>().is_ok() {
            address
        } else {
            String::new()
        },
    }
}

fn mac_number(mac: &str) -> Option<u64> {
    u64::from_str_radix(&mac.replace(':', ""), 16).ok()
}

/// `isInMacBlock`: `mac` is one of the box's block that starts at `base`.
fn is_in_mac_block(base: &str, mac: &str) -> bool {
    match (mac_number(base), mac_number(mac)) {
        (Some(base), Some(mac)) => mac >= base && mac - base < MAC_BLOCK_SIZE,
        _ => false,
    }
}

fn is_mac_of_box(device: &ControllerDevice, mac: &str) -> bool {
    !device.mac.is_empty() && is_in_mac_block(&device.mac, mac)
}

/// `isContradicted`: the device here has another serial, or MACs none of which are the box's.
fn is_contradicted(identity: &CandidateIdentity, device: &ControllerDevice) -> bool {
    if !identity.serial.is_empty()
        && !device.serial.is_empty()
        && identity.serial != to_serial_key(&device.serial)
    {
        return true;
    }
    !device.mac.is_empty()
        && !identity.macs.is_empty()
        && !identity.macs.iter().any(|mac| is_mac_of_box(device, mac))
}

fn count_by<'a>(keys: impl Iterator<Item = &'a str>) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for key in keys.filter(|key| !key.is_empty()) {
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// `matchControllerDevices`: the controller's device each device here is, by id - by serial,
/// by MAC, by an address and name both unique, or by a unique name and a MAC of the box.
pub fn match_controller_devices<'a>(
    devices: &'a [ControllerDevice],
    candidates: &[InventoryCandidate],
) -> HashMap<String, DeviceMatch<'a>> {
    let mut by_serial: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_mac: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_address: HashMap<String, &ControllerDevice> = HashMap::new();
    let mut by_name: HashMap<String, &ControllerDevice> = HashMap::new();
    for device in devices {
        let serial = to_serial_key(&device.serial);
        if !serial.is_empty() {
            by_serial.entry(serial).or_insert(device);
        }
        if !device.mac.is_empty() {
            by_mac.entry(device.mac.clone()).or_insert(device);
        }
        if !device.lan_ip.is_empty() {
            by_address.entry(device.lan_ip.clone()).or_insert(device);
        }
        let name = to_name_key(&device.name);
        if !name.is_empty() {
            by_name.entry(name).or_insert(device);
        }
    }
    let controller_names: Vec<String> = devices.iter().map(|d| to_name_key(&d.name)).collect();
    let controller_address_counts = count_by(devices.iter().map(|d| d.lan_ip.as_str()));
    let controller_name_counts = count_by(controller_names.iter().map(String::as_str));
    let mut seen = HashSet::new();
    let live: Vec<(&InventoryCandidate, CandidateIdentity)> = candidates
        .iter()
        .filter(|c| !c.id.trim().is_empty() && !c.is_archived && seen.insert(c.id.trim()))
        .map(|candidate| (candidate, identity_of(candidate)))
        .collect();
    let device_address_counts = count_by(live.iter().map(|(_, id)| id.address.as_str()));
    let device_name_counts = count_by(
        live.iter()
            .flat_map(|(_, id)| id.names.iter().map(String::as_str)),
    );
    let mut matches = HashMap::new();
    for (candidate, identity) in &live {
        let id = candidate.id.trim().to_string();
        if !identity.serial.is_empty() {
            if let Some(device) = by_serial.get(&identity.serial) {
                matches.insert(
                    id,
                    DeviceMatch {
                        device,
                        rule: MatchRule::SerialNumber,
                    },
                );
                continue;
            }
        }
        let by_mac_address = identity
            .macs
            .iter()
            .chain(std::iter::once(&identity.own_mac))
            .find_map(|mac| by_mac.get(mac));
        if let Some(device) = by_mac_address {
            if !is_contradicted(identity, device) {
                matches.insert(
                    id,
                    DeviceMatch {
                        device,
                        rule: MatchRule::MacAddress,
                    },
                );
            }
            continue;
        }
        if !identity.address.is_empty() {
            if let Some(device) = by_address.get(&identity.address) {
                if controller_address_counts.get(identity.address.as_str()) == Some(&1)
                    && device_address_counts.get(identity.address.as_str()) == Some(&1)
                    && !device.name.is_empty()
                    && identity.names.contains(&to_name_key(&device.name))
                    && !is_contradicted(identity, device)
                {
                    matches.insert(
                        id,
                        DeviceMatch {
                            device,
                            rule: MatchRule::AddressAndName,
                        },
                    );
                    continue;
                }
            }
        }
        let macs: Vec<&String> = identity
            .macs
            .iter()
            .chain(std::iter::once(&identity.own_mac))
            .filter(|mac| !mac.is_empty())
            .collect();
        let by_name_and_block = identity.names.iter().find_map(|name| {
            let device = by_name.get(name)?;
            (controller_name_counts.get(name.as_str()) == Some(&1)
                && device_name_counts.get(name.as_str()) == Some(&1)
                && macs.iter().any(|mac| is_mac_of_box(device, mac))
                && !is_contradicted(identity, device))
            .then_some(*device)
        });
        if let Some(device) = by_name_and_block {
            matches.insert(
                id,
                DeviceMatch {
                    device,
                    rule: MatchRule::NameAndMacBlock,
                },
            );
        }
    }
    matches
}

/// What a project's device holds that a controller's device could be (`ControllerIdentityHolder`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct IdentityHolder {
    /// Its serial number.
    pub serial_number: Option<String>,
    /// Its MAC.
    pub mac_address: Option<String>,
    /// The MAC discovery learned.
    pub learned_mac_address: Option<String>,
    /// Its address.
    pub hostname: Option<String>,
    /// Whether it is archived.
    pub is_archived: bool,
}

/// How a controller's device can be added (`ControllerDeviceAddVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceAddVerdict {
    /// Not a kind an ask may add.
    NotOffered,
    /// A device here is it.
    AlreadyHere,
    /// An archived device here holds its serial or MAC.
    Archived,
    /// It has no LAN address to be polled at.
    WithoutAddress,
    /// A device here holds its serial, its MAC or its address, or one added before it does.
    Taken,
    /// It can be added.
    Addable,
}

#[derive(Default)]
struct Held {
    serials: HashSet<String>,
    macs: HashSet<String>,
    addresses: HashSet<String>,
}

impl Held {
    /// `holdInto`.
    fn hold(&mut self, holder: &IdentityHolder) {
        let serial = to_serial_key(holder.serial_number.as_deref().unwrap_or(""));
        if !serial.is_empty() {
            self.serials.insert(serial);
        }
        for mac in [&holder.mac_address, &holder.learned_mac_address] {
            if let Some(mac) = mac.as_deref().and_then(normalize_mac) {
                self.macs.insert(mac);
            }
        }
        let address = holder.hostname.as_deref().unwrap_or("").trim();
        if !address.is_empty() {
            self.addresses.insert(address.to_string());
        }
    }
}

/// Whether an ask may add a device of this kind.
pub fn is_addable_product_type(product_type: &str) -> bool {
    ADDABLE_CONTROLLER_PRODUCT_TYPES.contains(&product_type)
}

/// `judgeControllerDevices`: each device's verdict, by serial.
pub fn judge_controller_devices(
    devices: &[ControllerDevice],
    matched_serials: &HashSet<String>,
    holders: &[IdentityHolder],
) -> HashMap<String, DeviceAddVerdict> {
    let (mut live, mut archived) = (Held::default(), Held::default());
    for holder in holders {
        if holder.is_archived {
            archived.hold(holder);
        } else {
            live.hold(holder);
        }
    }
    let mut claimed: HashSet<String> = HashSet::new();
    let mut verdicts = HashMap::new();
    for device in devices {
        let serial = to_serial_key(&device.serial);
        if serial.is_empty() || verdicts.contains_key(&device.serial) {
            continue;
        }
        let holds_mac = |held: &Held| !device.mac.is_empty() && held.macs.contains(&device.mac);
        let verdict = if !is_addable_product_type(&device.product_type) {
            DeviceAddVerdict::NotOffered
        } else if matched_serials.contains(&serial) {
            DeviceAddVerdict::AlreadyHere
        } else if archived.serials.contains(&serial) || holds_mac(&archived) {
            DeviceAddVerdict::Archived
        } else if device.lan_ip.is_empty() {
            DeviceAddVerdict::WithoutAddress
        } else if live.serials.contains(&serial)
            || holds_mac(&live)
            || live.addresses.contains(&device.lan_ip)
            || archived.addresses.contains(&device.lan_ip)
            || claimed.contains(&device.lan_ip)
        {
            DeviceAddVerdict::Taken
        } else {
            DeviceAddVerdict::Addable
        };
        if verdict == DeviceAddVerdict::Addable {
            claimed.insert(device.lan_ip.clone());
        }
        verdicts.insert(device.serial.clone(), verdict);
    }
    verdicts
}

/// `buildReadingOf` / `buildControllerReading`: what Meraki says the box is, as discovered
/// details keep it under `controller`.
pub fn controller_reading(
    device: &ControllerDevice,
    connection_id: Uuid,
    connection_name: &str,
    read_at: DateTime<Utc>,
) -> Option<Value> {
    let mut values = Map::new();
    for (field, value, max) in [
        ("name", &device.name, 100),
        ("model", &device.model, 100),
        ("serialNumber", &device.serial, 100),
        ("macAddress", &device.mac, 17),
        ("ipAddress", &device.lan_ip, 45),
        ("firmwareVersion", &device.firmware, 100),
        ("productType", &device.product_type, 32),
        ("networkName", &device.network_name, 100),
        ("address", &device.address, 255),
    ] {
        let kept = match field {
            "macAddress" => normalize_mac(substring_utf16(value, 1024)),
            "ipAddress" => clean_discovered_text(Some(value.as_str()), max)
                .filter(|text| text.parse::<IpAddr>().is_ok()),
            "productType" => clean_discovered_text(Some(value.as_str()), max)
                .filter(|text| NETWORK_CONTROLLER_PRODUCT_TYPES.contains(&text.as_str())),
            _ => clean_discovered_text(Some(value.as_str()), max),
        };
        if let Some(kept) = kept {
            values.insert(field.to_string(), json!(kept));
        }
    }
    if values.is_empty() {
        return None;
    }
    let mut read_by = json!({ "type": "networkController", "id": connection_id.to_string() });
    if let Some(name) = clean_discovered_text(Some(connection_name), 100) {
        read_by["name"] = json!(name);
    }
    Some(json!({
        "provider": "meraki",
        "readBy": read_by,
        "readAt": iso(read_at),
        "values": values,
    }))
}

/// Each text once, the empty ones left out.
fn distinct(texts: impl Iterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    texts
        .filter(|text| !text.is_empty() && seen.insert(text.clone()))
        .collect()
}

/// `NetworkDeviceService.findControllerMatchCandidates`.
pub async fn find_candidates(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    devices: &[ControllerDevice],
) -> Result<Vec<InventoryCandidate>, sqlx::Error> {
    let serials = distinct(devices.iter().map(|device| to_serial_key(&device.serial)));
    let macs = distinct(devices.iter().map(|device| device.mac.clone()));
    let addresses = distinct(devices.iter().map(|device| device.lan_ip.clone()));
    let names = distinct(devices.iter().map(|device| to_name_key(&device.name)));
    let rows = sqlx::query(
        r#"SELECT nd."_id"::text AS "id", nd."name", nd."hostname", nd."serialNumber",
             nd."macAddress", nd."sysName", COALESCE(nd."isArchived", false) AS "isArchived",
             nd."discoveredDetails", nd."refreshRequestedAt", nd."siteId"
           FROM "NetworkDevice" AS nd
           WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL AND nd."isArchived" = false
             AND (
               upper(btrim(nd."serialNumber")) = ANY($2::text[])
               OR lower(nd."macAddress") = ANY($3::text[])
               OR nd."hostname" = ANY($4::text[])
               OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
               OR (nd."discoveredDetails" -> 'ownMacAddress' ->> 'value') = ANY($3::text[])
               OR (nd."discoveredDetails" -> 'scannedMacAddress' ->> 'value') = ANY($3::text[])
               OR (nd."discoveredDetails" -> 'controller' -> 'readBy' ->> 'id') = $5
               OR (nd."discoveredDetails" -> 'controllerLinks' -> 'readBy' ->> 'id') = $5
               OR lower(btrim(nd."name")) = ANY($7::text[])
               OR lower(btrim(nd."sysName")) = ANY($7::text[])
               OR lower(btrim(nd."discoveredDetails" -> 'sysName' ->> 'value')) = ANY($7::text[])
             )
           LIMIT $6"#,
    )
    .bind(project_id)
    .bind(&serials)
    .bind(&macs)
    .bind(&addresses)
    .bind(connection_id.to_string())
    .bind(MAX_INVENTORY_CANDIDATES)
    .bind(&names)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(InventoryCandidate {
                id: row.try_get("id")?,
                name: row.try_get("name")?,
                hostname: row.try_get("hostname")?,
                serial_number: row.try_get("serialNumber")?,
                mac_address: row.try_get("macAddress")?,
                sys_name: row.try_get("sysName")?,
                is_archived: row.try_get("isArchived")?,
                discovered_details: row.try_get("discoveredDetails")?,
                refresh_requested_at: row.try_get("refreshRequestedAt")?,
                site_id: row.try_get("siteId")?,
            })
        })
        .collect()
}

/// `findHolders` (`NetworkDeviceService.findControllerIdentityHolders`): the project's
/// devices, archived ones included, holding an addable device's serial, MAC or address.
pub async fn find_holders(
    pool: &PgPool,
    project_id: Uuid,
    devices: &[ControllerDevice],
) -> Result<Vec<IdentityHolder>, sqlx::Error> {
    let addable = || {
        devices
            .iter()
            .filter(|device| is_addable_product_type(&device.product_type))
    };
    let serials = distinct(addable().map(|device| to_serial_key(&device.serial)));
    let macs = distinct(addable().map(|device| device.mac.clone()));
    let addresses = distinct(addable().map(|device| device.lan_ip.clone()));
    if serials.is_empty() && macs.is_empty() && addresses.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT nd."serialNumber", nd."macAddress",
             (nd."discoveredDetails" -> 'macAddress' ->> 'value') AS "learnedMacAddress",
             nd."hostname", COALESCE(nd."isArchived", false) AS "isArchived"
           FROM "NetworkDevice" AS nd
           WHERE nd."projectId" = $1 AND nd."deletedAt" IS NULL
             AND (
               upper(btrim(nd."serialNumber")) = ANY($2::text[])
               OR lower(nd."macAddress") = ANY($3::text[])
               OR (nd."discoveredDetails" -> 'macAddress' ->> 'value') = ANY($3::text[])
               OR nd."hostname" = ANY($4::text[])
             )
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(&serials)
    .bind(&macs)
    .bind(&addresses)
    .bind(MAX_INVENTORY_CANDIDATES)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(IdentityHolder {
                serial_number: row.try_get("serialNumber")?,
                mac_address: row.try_get("macAddress")?,
                learned_mac_address: row.try_get("learnedMacAddress")?,
                hostname: row.try_get("hostname")?,
                is_archived: row.try_get("isArchived")?,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(serial: &str, kind: &str, ip: &str, mac: &str, network: &str) -> ControllerDevice {
        ControllerDevice {
            serial: serial.to_string(),
            name: format!("dev-{serial}"),
            product_type: kind.to_string(),
            lan_ip: ip.to_string(),
            mac: mac.to_string(),
            network_name: network.to_string(),
            ..ControllerDevice::default()
        }
    }

    #[test]
    fn devices_are_judged_by_what_the_project_holds() {
        let devices = vec![
            device("Q1", "switch", "10.0.0.1", "aa:bb:cc:00:00:01", "HQ"),
            device("Q2", "switch", "10.0.0.2", "", "HQ"),
            device("Q3", "switch", "", "", "HQ"),
            device("Q4", "switch", "10.0.0.4", "", "HQ"),
            device("Q5", "switch", "10.0.0.4", "", "HQ"),
            device("Q6", "sensor", "10.0.0.6", "", "HQ"),
            device("Q7", "switch", "10.0.0.7", "aa:bb:cc:00:00:07", "HQ"),
            device("Q8", "switch", "10.0.0.8", "", "HQ"),
        ];
        let matched: HashSet<String> = ["Q1".to_string()].into_iter().collect();
        let holders = vec![
            IdentityHolder {
                hostname: Some("10.0.0.2".to_string()),
                ..IdentityHolder::default()
            },
            IdentityHolder {
                learned_mac_address: Some("AA-BB-CC-00-00-07".to_string()),
                is_archived: true,
                ..IdentityHolder::default()
            },
            IdentityHolder {
                serial_number: Some(" q8 ".to_string()),
                ..IdentityHolder::default()
            },
        ];
        let verdicts = judge_controller_devices(&devices, &matched, &holders);
        assert_eq!(verdicts.get("Q1"), Some(&DeviceAddVerdict::AlreadyHere));
        assert_eq!(verdicts.get("Q2"), Some(&DeviceAddVerdict::Taken));
        assert_eq!(verdicts.get("Q3"), Some(&DeviceAddVerdict::WithoutAddress));
        assert_eq!(verdicts.get("Q4"), Some(&DeviceAddVerdict::Addable));
        assert_eq!(
            verdicts.get("Q5"),
            Some(&DeviceAddVerdict::Taken),
            "Q4 took it"
        );
        assert_eq!(verdicts.get("Q6"), Some(&DeviceAddVerdict::NotOffered));
        assert_eq!(verdicts.get("Q7"), Some(&DeviceAddVerdict::Archived));
        assert_eq!(
            verdicts.get("Q8"),
            Some(&DeviceAddVerdict::Taken),
            "a live holder"
        );
    }

    #[test]
    fn a_device_here_is_matched_by_serial_mac_or_address_and_name() {
        let devices = vec![
            device("Q1", "switch", "10.0.0.1", "aa:bb:cc:00:00:00", "HQ"),
            device("Q2", "switch", "10.0.0.2", "aa:bb:cc:00:01:00", "HQ"),
            device("Q3", "switch", "10.0.0.3", "", "HQ"),
        ];
        let candidates = vec![
            InventoryCandidate {
                id: "a".to_string(),
                serial_number: Some("q1".to_string()),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "b".to_string(),
                discovered_details: Some(json!({"ownMacAddress": {"value": "aa:bb:cc:00:01:00"}})),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "c".to_string(),
                name: Some("DEV-Q3".to_string()),
                hostname: Some("10.0.0.3".to_string()),
                ..InventoryCandidate::default()
            },
            InventoryCandidate {
                id: "d".to_string(),
                hostname: Some("10.0.0.1".to_string()),
                name: Some("another".to_string()),
                ..InventoryCandidate::default()
            },
        ];
        let matches = match_controller_devices(&devices, &candidates);
        assert_eq!(
            matches.get("a").map(|m| m.device.serial.as_str()),
            Some("Q1")
        );
        assert_eq!(
            matches.get("b").map(|m| m.device.serial.as_str()),
            Some("Q2")
        );
        assert_eq!(
            matches.get("a").map(|m| m.rule),
            Some(MatchRule::SerialNumber)
        );
        assert_eq!(
            matches.get("c").map(|m| m.rule),
            Some(MatchRule::AddressAndName)
        );
        assert_eq!(
            matches.get("c").map(|m| m.device.serial.as_str()),
            Some("Q3")
        );
        assert!(
            !matches.contains_key("d"),
            "an address with another name is no match"
        );

        // MAC block helpers, contradiction checks, and NameAndMacBlock rule
        assert!(is_in_mac_block("aa:bb:cc:00:00:00", "aa:bb:cc:00:00:05"));
        assert!(!is_in_mac_block("aa:bb:cc:00:00:00", "ff:ff:ff:00:00:00"));
        assert!(!is_in_mac_block("not-a-mac", "aa:bb:cc:00:00:00"));

        let block_devices = vec![
            device("Q10", "switch", "10.0.1.1", "aa:bb:cc:00:10:00", "HQ"),
            device("Q11", "switch", "10.0.1.2", "aa:bb:cc:00:20:00", "HQ"),
        ];
        let block_candidates = vec![
            // Unique name + MAC inside Q10's block (+3) -> NameAndMacBlock match!
            InventoryCandidate {
                id: "m-block".to_string(),
                name: Some("DEV-Q10".to_string()),
                mac_address: Some("aa:bb:cc:00:10:03".to_string()),
                ..InventoryCandidate::default()
            },
            // Contradicted by different serial number -> rejected
            InventoryCandidate {
                id: "m-bad-serial".to_string(),
                serial_number: Some("OTHER-SERIAL".to_string()),
                name: Some("DEV-Q11".to_string()),
                mac_address: Some("aa:bb:cc:00:20:01".to_string()),
                ..InventoryCandidate::default()
            },
            // Contradicted by out-of-block MAC -> rejected
            InventoryCandidate {
                id: "m-bad-mac".to_string(),
                name: Some("DEV-Q11".to_string()),
                hostname: Some("10.0.1.2".to_string()),
                mac_address: Some("11:22:33:44:55:66".to_string()),
                ..InventoryCandidate::default()
            },
        ];
        let block_matches = match_controller_devices(&block_devices, &block_candidates);
        assert_eq!(
            block_matches.get("m-block").map(|m| m.rule),
            Some(MatchRule::NameAndMacBlock)
        );
        assert!(!block_matches.contains_key("m-bad-serial"));
        assert!(!block_matches.contains_key("m-bad-mac"));
    }
}
