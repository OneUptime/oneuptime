//! What scans of another network left on a device.
//!
//! Sites number their networks alike, so what a scan finds at an address says something of a
//! device only when the scan's probe knows the device there ([`super::devices`]). Earlier
//! versions did not ask: every device of the project at an address was given what any scan had
//! found at it, its details and, when discovery had named the device less well, its name. The
//! next scan that does know the device takes that off it again ([`forget`]), before it names the
//! device and writes what it read of it.

use super::details::{
    match_machine, AddressFindings, DeviceAtAddress, MachineMatch, OTHER_MACHINE,
};
use super::devices::{devices_it_may_be, ListedDevice};
use super::hosts::{device_name, fallback_device_name, DiscoveredHost, ImportScan};
use super::names::DeviceNameSource;
use crate::device_address_scope::sites_reached;
use crate::infra_jobs::discovered_inventory::{
    merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Devices one read looks up.
const LOOKUP_CHUNK_SIZE: usize = 500;

/// The scan that read an entry of a device's details, when a scan did.
fn read_by(entry: &Value) -> Option<Uuid> {
    let reader = entry.get("readBy")?;
    (reader.get("type")?.as_str()? == "discoveryScan").then_some(())?;
    Uuid::parse_str(reader.get("id")?.as_str()?).ok()
}

/// A device that other scans than the one at hand left something on.
#[derive(Debug, Clone, Default)]
struct Marked {
    device: ListedDevice,
    dns_name: Option<String>,
    discovered_name: Option<String>,
    discovered_name_source: Option<String>,
    details: Map<String, Value>,
}

impl Marked {
    fn address(&self) -> &str {
        self.device.hostname.as_deref().unwrap_or_default()
    }

    /// The scans that left something on it.
    fn scans(&self) -> HashSet<Uuid> {
        self.details.values().filter_map(read_by).collect()
    }

    /// The entries that `scans` left.
    fn entries_of<'a>(
        &'a self,
        scans: &'a HashSet<Uuid>,
    ) -> impl Iterator<Item = (&'a String, &'a Value)> {
        let is_theirs = |entry: &Value| read_by(entry).is_some_and(|scan| scans.contains(&scan));
        self.details
            .iter()
            .filter(move |(_, entry)| is_theirs(entry))
    }

    /// What `scans` read as `field`: of what they took for the device, and of a machine they
    /// noted as another one at its address.
    fn said_by<'a>(&'a self, scans: &'a HashSet<Uuid>, field: &str) -> Vec<&'a str> {
        self.entries_of(scans)
            .filter_map(|(key, entry)| {
                let value = match key.as_str() {
                    OTHER_MACHINE => entry.get(field),
                    key if key == field => entry.get("value"),
                    _ => None,
                };
                value.and_then(Value::as_str)
            })
            .collect()
    }

    /// Whether the machine that `scans` described is another one than `found`.
    fn is_not_what_they_read(&self, scans: &HashSet<Uuid>, found: &AddressFindings) -> bool {
        let read = |field: &str| {
            self.said_by(scans, field)
                .first()
                .map(|text| text.to_string())
        };
        let described = DeviceAtAddress {
            sys_name: read("sysName"),
            sys_object_id: read("sysObjectId"),
            dns_name: read("dnsName"),
            discovered_name: read("netbiosName"),
            discovered_name_source: Some(DeviceNameSource::NetbiosName.as_str().to_string()),
            ..DeviceAtAddress::default()
        };
        match_machine(&described, found) == MachineMatch::Other
    }

    /// Whether discovery named it after a machine that `scans` read.
    fn has_name_of(&self, scans: &HashSet<Uuid>) -> bool {
        let Some(name) = self.discovered_name.as_deref() else {
            return false;
        };
        [
            ("sysName", "sysName"),
            ("netbiosName", "netbiosName"),
            ("dnsName", "dnsHostname"),
        ]
        .into_iter()
        .any(|(entry, field)| {
            self.said_by(scans, entry)
                .into_iter()
                .any(|value| is_named_after(name, self.address(), field, value))
        })
    }

    /// Whether its DNS name is one that `scans` read.
    fn has_dns_name_of(&self, scans: &HashSet<Uuid>) -> bool {
        self.dns_name.as_deref().is_some_and(|name| {
            self.said_by(scans, "dnsName")
                .iter()
                .any(|read| read.eq_ignore_ascii_case(name))
        })
    }

    /// Takes the names that `scans` gave it off it, unless somebody changed them meanwhile. It
    /// goes by its name until a scan finds its own: as by its address, which any name is better
    /// than.
    async fn give_up_names(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        scans: &HashSet<Uuid>,
    ) -> Result<(), sqlx::Error> {
        let (has_name, has_dns_name) = (self.has_name_of(scans), self.has_dns_name_of(scans));
        if !has_name && !has_dns_name {
            return Ok(());
        }
        let (name, source) = match self.discovered_name.as_deref() {
            Some(name) if has_name && self.device.name.as_deref() == Some(name) => {
                (Some(name), Some(DeviceNameSource::Address.as_str()))
            }
            _ if has_name => (None, None),
            name => (name, self.discovered_name_source.as_deref()),
        };
        sqlx::query(
            r#"UPDATE "NetworkDevice"
               SET "discoveredName" = $3, "discoveredNameSource" = $4, "dnsName" = $5,
                   "updatedAt" = now(), "version" = "version" + 1
               WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL
                 AND "name" IS NOT DISTINCT FROM $6
                 AND "discoveredName" IS NOT DISTINCT FROM $7
                 AND "discoveredNameSource" IS NOT DISTINCT FROM $8
                 AND "dnsName" IS NOT DISTINCT FROM $9"#,
        )
        .bind(project_id)
        .bind(self.device.id)
        .bind(name)
        .bind(source)
        .bind(self.dns_name.as_deref().filter(|_| !has_dns_name))
        .bind(&self.device.name)
        .bind(&self.discovered_name)
        .bind(&self.discovered_name_source)
        .bind(&self.dns_name)
        .execute(pool)
        .await?;
        Ok(())
    }
}

/// Whether a scan that read `value` as the `field` of the machine at `address` names it `name`:
/// whole or by its first label, with the address behind it when another device has that name.
fn is_named_after(name: &str, address: &str, field: &str, value: &str) -> bool {
    let host = DiscoveredHost::from_iter([
        ("ipAddress".to_string(), json!(address)),
        (field.to_string(), json!(value)),
    ]);
    [false, true].into_iter().any(|short| {
        [
            device_name(&host, short),
            fallback_device_name(&host, short),
        ]
        .iter()
        .any(|given| given == name)
    })
}

/// Those of `known` that other scans than `scan` left something on.
async fn marked_devices(
    pool: &PgPool,
    scan: &ImportScan,
    known: &[ListedDevice],
) -> Result<Vec<Marked>, sqlx::Error> {
    let by_id: HashMap<Uuid, &ListedDevice> =
        known.iter().map(|device| (device.id, device)).collect();
    let ids: Vec<Uuid> = by_id.keys().copied().collect();
    let mut marked = Vec::new();
    for chunk in ids.chunks(LOOKUP_CHUNK_SIZE) {
        let rows = sqlx::query(
            r#"SELECT d."_id", d."dnsName", d."discoveredName", d."discoveredNameSource",
                      d."discoveredDetails"
               FROM "NetworkDevice" d
               WHERE d."projectId" = $1 AND d."_id" = ANY($2) AND d."deletedAt" IS NULL
                 AND EXISTS (
                   SELECT 1
                   FROM jsonb_each(CASE jsonb_typeof(d."discoveredDetails")
                                     WHEN 'object' THEN d."discoveredDetails"
                                     ELSE '{}'::jsonb END) AS entry
                   WHERE entry."value" -> 'readBy' ->> 'type' = 'discoveryScan'
                     AND entry."value" -> 'readBy' ->> 'id' <> $3)"#,
        )
        .bind(scan.project_id)
        .bind(chunk)
        .bind(scan.id.to_string())
        .fetch_all(pool)
        .await?;
        for row in &rows {
            let id: Uuid = row.try_get("_id")?;
            let Some(device) = by_id.get(&id) else {
                continue;
            };
            let details: Value = row.try_get("discoveredDetails")?;
            marked.push(Marked {
                device: (*device).clone(),
                dns_name: row.try_get("dnsName")?,
                discovered_name: row.try_get("discoveredName")?,
                discovered_name_source: row.try_get("discoveredNameSource")?,
                details: details.as_object().cloned().unwrap_or_default(),
            });
        }
    }
    Ok(marked)
}

/// The other scans that left something on `marked`, by the probe that ran them. A scan that is
/// gone does not say which network it was of, so what it left stays.
async fn scans_by_probe(
    pool: &PgPool,
    scan: &ImportScan,
    marked: &[Marked],
) -> Result<HashMap<Uuid, HashSet<Uuid>>, sqlx::Error> {
    let scans: HashSet<Uuid> = marked.iter().flat_map(Marked::scans).collect();
    let rows: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "probeId", "_id" FROM "NetworkDeviceDiscoveryScan"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "probeId" IS DISTINCT FROM $3"#,
    )
    .bind(scan.project_id)
    .bind(scans.into_iter().collect::<Vec<_>>())
    .bind(scan.probe_id)
    .fetch_all(pool)
    .await?;
    let mut by_probe: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (probe, left_by) in rows {
        by_probe.entry(probe).or_default().insert(left_by);
    }
    Ok(by_probe)
}

/// Those of `marked` that the scan's probe polls in a site it otherwise has nothing to do with:
/// a name of another network's machine brought them there.
async fn out_of_place(
    pool: &PgPool,
    scan: &ImportScan,
    marked: &[Marked],
) -> Result<HashSet<Uuid>, sqlx::Error> {
    let Some(probe) = scan.probe_id else {
        return Ok(HashSet::new());
    };
    let polled = |device: &&Marked| device.device.probe_id == Some(probe);
    let sites: HashSet<Uuid> = marked
        .iter()
        .filter(polled)
        .filter_map(|device| device.device.site_id)
        .collect();
    if sites.is_empty() {
        return Ok(HashSet::new());
    }
    let sites: Vec<Uuid> = sites.into_iter().collect();
    let ids: Vec<Uuid> = marked.iter().map(|device| device.device.id).collect();
    let reached = sites_reached(pool, scan.project_id, &[probe], &sites, &ids).await?;
    Ok(marked
        .iter()
        .filter(polled)
        .filter(|device| {
            let site = device.device.site_id;
            site.is_some_and(|site| !reached.contains(&site))
        })
        .map(|device| device.device.id)
        .collect())
}

/// Takes what scans of another network left off `known`, the devices the scan's probe knows at
/// the addresses it found something at: the details they wrote and the names that came with
/// them. Returns how many devices it did so for.
///
/// A scan is of another network when its probe does not know the device at its address. It is,
/// too, when it only knows the device because that name brought it into the probe's site, and what
/// the scan at hand found at the address is not the machine it described.
pub(super) async fn forget(
    pool: &PgPool,
    scan: &ImportScan,
    known: &[ListedDevice],
    findings: &[(String, AddressFindings)],
) -> Result<usize, sqlx::Error> {
    let marked = marked_devices(pool, scan, known).await?;
    if marked.is_empty() {
        return Ok(0);
    }
    let found: HashMap<&str, &AddressFindings> = findings
        .iter()
        .map(|(address, found)| (address.as_str(), found))
        .collect();
    let by_probe = scans_by_probe(pool, scan, &marked).await?;
    let out_of_place = out_of_place(pool, scan, &marked).await?;
    let mut others: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
    for (probe, scans) in &by_probe {
        let theirs: Vec<&Marked> = marked
            .iter()
            .filter(|device| !device.scans().is_disjoint(scans))
            .collect();
        let addresses: Vec<String> = theirs
            .iter()
            .map(|device| device.address().to_string())
            .collect();
        let there = devices_it_may_be(pool, scan.project_id, &addresses, Some(*probe)).await?;
        for device in theirs {
            let id = device.device.id;
            let may_be = there.get(device.address());
            let knows_it = may_be.is_some_and(|there| there.iter().any(|it| it.id == id));
            let is_brought = || {
                out_of_place.contains(&id)
                    && found
                        .get(device.address())
                        .is_some_and(|found| device.is_not_what_they_read(scans, found))
            };
            if !knows_it || is_brought() {
                others.entry(id).or_default().extend(scans);
            }
        }
    }
    let mut patches = Vec::new();
    for device in &marked {
        let Some(scans) = others.get(&device.device.id) else {
            continue;
        };
        // The names first: what is written about them says whose they are.
        device.give_up_names(pool, scan.project_id, scans).await?;
        patches.push(DiscoveredDetailsPatch {
            device_id: device.device.id,
            set: Map::new(),
            unset: device
                .entries_of(scans)
                .map(|(key, _)| key.clone())
                .collect(),
        });
    }
    merge_discovered_details(pool, scan.project_id, &patches, WhenHeld::Leave).await?;
    Ok(patches.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    const OURS: Uuid = Uuid::from_u128(1);
    const THEIRS: Uuid = Uuid::from_u128(2);

    fn entry(value: &str, scan: Uuid) -> Value {
        json!({
            "value": value, "method": "snmp", "readAt": "2026-12-01T00:00:00.000Z",
            "readBy": { "type": "discoveryScan", "id": scan.to_string() }
        })
    }

    fn marked(name: &str, details: Value) -> Marked {
        Marked {
            device: ListedDevice {
                name: Some(name.to_string()),
                hostname: Some("10.0.0.5".to_string()),
                ..ListedDevice::default()
            },
            discovered_name: Some(name.to_string()),
            details: details.as_object().cloned().unwrap_or_default(),
            ..Marked::default()
        }
    }

    #[test]
    fn what_a_scan_left_is_told_from_what_others_read() {
        let device = marked(
            "till-1",
            json!({
                "sysName": entry("till-1", THEIRS),
                "serialNumber": entry("SN-1", THEIRS),
                "netbiosName": entry("TILL-2", OURS),
                "macAddress": {
                    "value": "00:00:5e:00:53:01", "method": "arpTable",
                    "readBy": { "type": "networkDevice", "id": THEIRS.to_string() }
                }
            }),
        );
        let theirs = HashSet::from([THEIRS]);
        assert_eq!(device.scans(), HashSet::from([OURS, THEIRS]));
        let keys: HashSet<&str> = device
            .entries_of(&theirs)
            .map(|(key, _)| key.as_str())
            .collect();
        assert_eq!(keys, HashSet::from(["serialNumber", "sysName"]));
        assert!(device.has_name_of(&theirs));
        assert!(!device.has_name_of(&HashSet::from([OURS])));
    }

    #[test]
    fn a_name_is_known_again_in_every_form_a_scan_gives_it() {
        let theirs = HashSet::from([THEIRS]);
        let details = json!({
            "otherMachine": {
                "dnsName": "till-1.store-0001.corp.example.com", "sysName": "till-one",
                "readBy": { "type": "discoveryScan", "id": THEIRS.to_string() }
            }
        });
        for name in [
            "till-1.store-0001.corp.example.com",
            "till-1.store-0001.corp.example.com (10.0.0.5)",
            "till-1",
            "till-1 (10.0.0.5)",
            "till-one",
        ] {
            assert!(marked(name, details.clone()).has_name_of(&theirs), "{name}");
        }
        for name in ["till-2", "till-1 (10.0.0.6)", "10.0.0.5"] {
            assert!(
                !marked(name, details.clone()).has_name_of(&theirs),
                "{name}"
            );
        }
        let mut device = marked("Front desk", details);
        device.dns_name = Some("Till-1.store-0001.corp.example.com".to_string());
        assert!(device.has_dns_name_of(&theirs));
        device.dns_name = Some("till-1".to_string());
        assert!(!device.has_dns_name_of(&theirs));
    }

    #[test]
    fn two_scans_read_two_machines_only_when_what_they_say_of_themselves_differs() {
        let theirs = HashSet::from([THEIRS]);
        let device = marked("till-1", json!({ "sysName": entry("till-1", THEIRS) }));
        let found = |name: &str| AddressFindings {
            snmp: vec![("sysName", name.to_string())],
            ..AddressFindings::default()
        };
        assert!(device.is_not_what_they_read(&theirs, &found("till-2")));
        assert!(!device.is_not_what_they_read(&theirs, &found("TILL-1")));
        // The host answered nothing but the ping.
        assert!(!device.is_not_what_they_read(&theirs, &AddressFindings::default()));
    }
}
