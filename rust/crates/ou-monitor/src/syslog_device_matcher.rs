//! Whose syslog a message is, when it arrives with no address to go by: posted to
//! `/syslog/v1/logs` by a relay or a server, for many devices from one address (Node's
//! `SyslogDeviceMatcher.findDeviceInProject`).
//!
//! The device is found by what the message says about itself: a MAC address, a serial number or
//! an address of one device of the project, else a name exactly one device has - its own name,
//! its system name, its DNS name, its discovered name, or the name it was registered by, whole
//! or without its domain. A name two devices share matches neither.
//!
//! A message a probe forwards is stored for each device of the probe its address is
//! ([`attribute_from_source`], `SyslogDeviceMatcher.attribute`), or for the device of their
//! project the message names instead, the sender kept as its relay; from an address no device of
//! the probe has, for the one device of the project with that address, else the one it names.
//!
//! Syslog arrives by the hundred a second, so each project's devices are read once per
//! [`PROJECT_DEVICE_INDEX_TTL`] and kept in this process: a device added, renamed or given
//! another address starts receiving its messages within that long.

use crate::snmp_trap_routing::{
    canonicalize_ip_or_host, parse_other_addresses, TrapCandidateDevice,
};
use ou_network_events::device_vendor::device_vendor_text;
use ou_network_events::syslog::vendor::SyslogDeviceIdentity;
use ou_network_events::text::{is_js_whitespace, js_trim};
use parking_lot::Mutex;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How long a project's devices are kept before they are read again (`CACHE_TTL_MS`).
pub const PROJECT_DEVICE_INDEX_TTL: Duration = Duration::from_secs(60);
/// How many projects' devices are kept at once (Node's cache held 2,000).
const MAX_CACHED_PROJECTS: usize = 2_000;
/// The most devices of a project read (`LIMIT_MAX`).
const MAX_PROJECT_DEVICES: i64 = 10_000;

/// What a host name never is: a name that tells two machines apart.
const NAMES_THAT_NAME_NOBODY: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "(none)",
    "none",
    "unknown",
    "-",
];

/// A network device a message is stored for (`SyslogDevice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyslogDevice {
    pub id: Uuid,
    pub project_id: Uuid,
    /// The device's name; empty when it has none.
    pub name: String,
    /// Everything that says who made it, handed to the syslog parsers as its vendor.
    pub vendor_text: String,
}

/// How a message was matched to its device (`SyslogDeviceMatchKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyslogDeviceMatchKind {
    /// The address it came from.
    SourceAddress,
    /// A MAC address the message gives.
    MacAddress,
    /// A serial number the message gives.
    SerialNumber,
    /// An address the message gives.
    Address,
    /// A host name the message gives.
    Hostname,
}

impl SyslogDeviceMatchKind {
    /// The value of `syslog.matchedBy`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceAddress => "source-address",
            Self::MacAddress => "mac-address",
            Self::SerialNumber => "serial-number",
            Self::Address => "address",
            Self::Hostname => "hostname",
        }
    }
}

/// The device a message is about, and how it was found (`SyslogDeviceAttribution`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyslogDeviceAttribution {
    pub device: SyslogDevice,
    pub matched_by: SyslogDeviceMatchKind,
    /// The device that passed the message on for the one it names; `None` when the device sent
    /// it itself.
    pub relay: Option<SyslogDevice>,
}

/// Where a message a probe forwards goes (`SyslogAttribution`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyslogAttribution {
    /// The devices it is stored for: one log each.
    pub devices: Vec<SyslogDeviceAttribution>,
    /// The project that keeps a message no device claims; `None` when a device does, or when
    /// there is no project to keep it for.
    pub unmatched_project_id: Option<Uuid>,
}

/// One device as the index reads it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectDeviceRow {
    pub id: Uuid,
    pub project_id: Uuid,
    pub name: Option<String>,
    pub hostname: Option<String>,
    pub dns_name: Option<String>,
    pub other_addresses: Option<String>,
    pub discovered_name: Option<String>,
    pub mac_address: Option<String>,
    pub sys_name: Option<String>,
    pub sys_descr: Option<String>,
    pub sys_object_id: Option<String>,
    pub vendor: Option<String>,
    pub serial_number: Option<String>,
}

/// Everything a project's devices are known by (`ProjectDeviceIndex`).
#[derive(Debug, Default)]
pub struct ProjectDeviceIndex {
    by_id: HashMap<Uuid, SyslogDevice>,
    by_address: HashMap<String, Vec<Uuid>>,
    by_mac: HashMap<String, Vec<Uuid>>,
    by_serial: HashMap<String, Vec<Uuid>>,
    by_name: HashMap<String, Vec<Uuid>>,
}

fn add_to(map: &mut HashMap<String, Vec<Uuid>>, key: String, device: Uuid) {
    if key.is_empty() {
        return;
    }
    let entries = map.entry(key).or_default();
    if !entries.contains(&device) {
        entries.push(device);
    }
}

/// Whether `value` is an IP address, as Node's `IP.isIP` read it.
fn is_ip_address(value: &str) -> bool {
    js_trim(value).parse::<IpAddr>().is_ok()
}

/// A name as it is compared: trimmed, lower case, without a trailing dot (`normalizeName`).
fn normalize_name(value: Option<&str>) -> String {
    js_trim(value.unwrap_or(""))
        .to_lowercase()
        .trim_end_matches('.')
        .to_string()
}

/// "sw-core-1" of "sw-core-1.example.com"; empty when the name has no domain (`shortName`).
fn short_name(name: &str) -> String {
    match name.find('.') {
        Some(dot) if dot > 0 => name[..dot].to_string(),
        _ => String::new(),
    }
}

/// A MAC address as `aa:bb:cc:dd:ee:ff`, or `None` when it is none (`normalizeMac`): trimmed,
/// lower case, without a `0x`, with `:`, `-`, `.` and white space taken out, it must be twelve
/// hex digits.
pub fn normalize_mac(value: Option<&str>) -> Option<String> {
    let lowered = js_trim(value?).to_lowercase();
    let without_prefix = lowered.strip_prefix("0x").unwrap_or(&lowered);
    let hex: String = without_prefix
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | '.') && !is_js_whitespace(*c))
        .collect();
    if hex.len() != 12 || !hex.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')) {
        return None;
    }
    let pairs: Vec<&str> = (0..12)
        .step_by(2)
        .filter_map(|at| hex.get(at..at + 2))
        .collect();
    Some(pairs.join(":"))
}

fn serial_key(value: Option<&str>) -> String {
    js_trim(value.unwrap_or("")).to_uppercase()
}

impl ProjectDeviceIndex {
    /// The index of `rows`, a project's devices.
    pub fn from_rows(rows: &[ProjectDeviceRow]) -> Self {
        let mut index = Self::default();
        for row in rows {
            let device = SyslogDevice {
                id: row.id,
                project_id: row.project_id,
                name: js_trim(row.name.as_deref().unwrap_or("")).to_string(),
                vendor_text: device_vendor_text(
                    row.vendor.as_deref(),
                    row.sys_object_id.as_deref(),
                    row.sys_descr.as_deref(),
                ),
            };
            index.by_id.insert(device.id, device);

            let hostname = js_trim(row.hostname.as_deref().unwrap_or(""));
            if !hostname.is_empty() && is_ip_address(hostname) {
                add_to(
                    &mut index.by_address,
                    canonicalize_ip_or_host(hostname),
                    row.id,
                );
            }
            for address in parse_other_addresses(row.other_addresses.as_deref()) {
                if is_ip_address(&address) {
                    add_to(&mut index.by_address, address, row.id);
                }
            }
            if let Some(mac) = normalize_mac(row.mac_address.as_deref()) {
                add_to(&mut index.by_mac, mac, row.id);
            }
            add_to(
                &mut index.by_serial,
                serial_key(row.serial_number.as_deref()),
                row.id,
            );

            // A device registered by name is known by that name too.
            let registered_name = (!is_ip_address(hostname)).then_some(hostname);
            for candidate in [
                row.name.as_deref(),
                row.sys_name.as_deref(),
                row.dns_name.as_deref(),
                row.discovered_name.as_deref(),
                registered_name,
            ] {
                let name = normalize_name(candidate);
                if name.is_empty() || is_ip_address(&name) {
                    continue;
                }
                let short = short_name(&name);
                add_to(&mut index.by_name, name, row.id);
                add_to(&mut index.by_name, short, row.id);
            }
        }
        index
    }

    /// How many devices the index holds.
    pub fn len(&self) -> usize {
        self.by_id.len()
    }

    /// Whether the index holds no device.
    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty()
    }

    /// The one device a key names, or `None` when none or several do (`onlyDevice`).
    fn only_device(&self, map: &HashMap<String, Vec<Uuid>>, key: &str) -> Option<&SyslogDevice> {
        if key.is_empty() {
            return None;
        }
        match map.get(key).map(Vec::as_slice) {
            Some([only]) => self.by_id.get(only),
            _ => None,
        }
    }

    /// The device a message names by a MAC address, a serial number or an address, when exactly
    /// one device of the project has it (`findByWhatCannotBeMistaken`).
    fn find_by_what_cannot_be_mistaken(
        &self,
        identity: &SyslogDeviceIdentity,
        header_hostname: Option<&str>,
    ) -> Option<SyslogDeviceAttribution> {
        let found = |device: &SyslogDevice, matched_by| SyslogDeviceAttribution {
            device: device.clone(),
            matched_by,
            relay: None,
        };
        if let Some(mac) = normalize_mac(identity.mac_address.as_deref()) {
            if let Some(device) = self.only_device(&self.by_mac, &mac) {
                return Some(found(device, SyslogDeviceMatchKind::MacAddress));
            }
        }
        let serial = serial_key(identity.serial_number.as_deref());
        if let Some(device) = self.only_device(&self.by_serial, &serial) {
            return Some(found(device, SyslogDeviceMatchKind::SerialNumber));
        }
        // An address the message gives for its device: a field of its own, or an address
        // written where the header's host name goes (RFC 3164 allows either there).
        for candidate in [
            identity.ip_address.as_deref(),
            identity.hostname.as_deref(),
            header_hostname,
        ] {
            let address = js_trim(candidate.unwrap_or(""));
            if address.is_empty() || !is_ip_address(address) {
                continue;
            }
            if let Some(device) =
                self.only_device(&self.by_address, &canonicalize_ip_or_host(address))
            {
                return Some(found(device, SyslogDeviceMatchKind::Address));
            }
        }
        None
    }

    /// The device a name is the name of, whole or without its domain, when it is one device's
    /// alone (`findByName`).
    fn find_by_name(&self, candidates: [Option<&str>; 2]) -> Option<SyslogDeviceAttribution> {
        for candidate in candidates {
            let name = normalize_name(candidate);
            if name.is_empty()
                || is_ip_address(&name)
                || NAMES_THAT_NAME_NOBODY.contains(&name.as_str())
            {
                continue;
            }
            let device = self
                .only_device(&self.by_name, &name)
                .or_else(|| self.only_device(&self.by_name, &short_name(&name)));
            if let Some(device) = device {
                return Some(SyslogDeviceAttribution {
                    device: device.clone(),
                    matched_by: SyslogDeviceMatchKind::Hostname,
                    relay: None,
                });
            }
        }
        None
    }

    /// The device of the project a message names: by MAC address, serial number or address,
    /// else by name - the message's own, then its header's. `None` when it names no device, or
    /// more than one.
    pub fn find(
        &self,
        identity: &SyslogDeviceIdentity,
        header_hostname: Option<&str>,
    ) -> Option<SyslogDeviceAttribution> {
        self.find_by_what_cannot_be_mistaken(identity, header_hostname)
            .or_else(|| self.find_by_name([identity.hostname.as_deref(), header_hostname]))
    }

    /// The devices of the project known by `address`, a canonical one: it is their host name or
    /// one of their other addresses.
    pub(crate) fn devices_at(&self, address: &str) -> &[Uuid] {
        self.by_address.get(address).map_or(&[], Vec::as_slice)
    }

    /// The one device of the project at `address`, or `None` when none or several are: sites
    /// that reuse the same private addresses each have a device at 192.168.1.1, and a message
    /// from that address is not known to be any of theirs.
    pub fn only_device_at(&self, address: &str) -> Option<SyslogDeviceAttribution> {
        let address = js_trim(address);
        if !is_ip_address(address) {
            return None;
        }
        self.only_device(&self.by_address, &canonicalize_ip_or_host(address))
            .map(|device| SyslogDeviceAttribution {
                device: device.clone(),
                matched_by: SyslogDeviceMatchKind::SourceAddress,
                relay: None,
            })
    }

    /// Whom a message from `source`, a device of this project its address is, is stored for
    /// (one step of `attributeFromSource`): the device of the project it names by what cannot
    /// be mistaken, or by the name a controller gives a device it manages (never its header's),
    /// with `source` as its relay; else `source` itself.
    pub fn attribute_from(
        &self,
        source: SyslogDevice,
        identity: &SyslogDeviceIdentity,
        header_hostname: Option<&str>,
    ) -> SyslogDeviceAttribution {
        let source = self.by_id.get(&source.id).cloned().unwrap_or(source);
        let named = self
            .find_by_what_cannot_be_mistaken(identity, header_hostname)
            .or_else(|| {
                identity
                    .managed_device
                    .then(|| self.find_by_name([identity.hostname.as_deref(), None]))
                    .flatten()
            });
        match named {
            Some(named) if named.device.id != source.id => SyslogDeviceAttribution {
                relay: Some(source),
                ..named
            },
            _ => SyslogDeviceAttribution {
                device: source,
                matched_by: SyslogDeviceMatchKind::SourceAddress,
                relay: None,
            },
        }
    }
}

/// Whom a message a probe forwards is stored for (`SyslogDeviceMatcher.attribute`), given
/// `source_devices`, the devices of the probe its address is, and `index_of`, each project's
/// device index:
///
/// - Each device of the probe the address is, or the device of its project the message names
///   instead ([`ProjectDeviceIndex::attribute_from`]); a device named twice is stored once.
/// - Else, on a project's own probe, the one device of the project at that address, else the
///   one the message names; else the project keeps it as unmatched.
/// - Else (a global probe, which has no project to ask) nobody.
pub fn attribute_from_source(
    source_devices: &[TrapCandidateDevice],
    probe_project_id: Option<Uuid>,
    source_ip: &str,
    identity: &SyslogDeviceIdentity,
    header_hostname: Option<&str>,
    index_of: &dyn Fn(Uuid) -> Option<Arc<ProjectDeviceIndex>>,
) -> SyslogAttribution {
    if !source_devices.is_empty() {
        let mut devices: Vec<SyslogDeviceAttribution> = Vec::new();
        for candidate in source_devices {
            let source = SyslogDevice {
                id: candidate.id,
                project_id: candidate.project_id,
                name: js_trim(&candidate.name).to_string(),
                vendor_text: candidate.vendor_text(),
            };
            let attribution = match index_of(candidate.project_id) {
                Some(index) => index.attribute_from(source, identity, header_hostname),
                None => SyslogDeviceAttribution {
                    device: source,
                    matched_by: SyslogDeviceMatchKind::SourceAddress,
                    relay: None,
                },
            };
            if !devices
                .iter()
                .any(|kept| kept.device.id == attribution.device.id)
            {
                devices.push(attribution);
            }
        }
        return SyslogAttribution {
            devices,
            unmatched_project_id: None,
        };
    }
    let Some(project_id) = probe_project_id else {
        return SyslogAttribution::default();
    };
    let found = index_of(project_id).and_then(|index| {
        index
            .only_device_at(source_ip)
            .or_else(|| index.find(identity, header_hostname))
    });
    match found {
        Some(found) => SyslogAttribution {
            devices: vec![found],
            unmatched_project_id: None,
        },
        None => SyslogAttribution {
            devices: Vec::new(),
            unmatched_project_id: Some(project_id),
        },
    }
}

/// Whether a message says anything a device could be found by.
pub fn names_something(identity: &SyslogDeviceIdentity, header_hostname: Option<&str>) -> bool {
    [
        header_hostname,
        identity.hostname.as_deref(),
        identity.mac_address.as_deref(),
        identity.serial_number.as_deref(),
        identity.ip_address.as_deref(),
    ]
    .iter()
    .any(|value| value.is_some_and(|value| !value.is_empty()))
}

fn device_row(row: &PgRow) -> Result<ProjectDeviceRow, sqlx::Error> {
    Ok(ProjectDeviceRow {
        id: row.try_get("_id")?,
        project_id: row.try_get("projectId")?,
        name: row.try_get("name")?,
        hostname: row.try_get("hostname")?,
        dns_name: row.try_get("dnsName")?,
        other_addresses: row.try_get("otherAddresses")?,
        discovered_name: row.try_get("discoveredName")?,
        mac_address: row.try_get("macAddress")?,
        sys_name: row.try_get("sysName")?,
        sys_descr: row.try_get("sysDescr")?,
        sys_object_id: row.try_get("sysObjectId")?,
        vendor: row.try_get("vendor")?,
        serial_number: row.try_get("serialNumber")?,
    })
}

/// A project's devices, read from the database.
pub async fn load_project_device_index(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<ProjectDeviceIndex, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "hostname", "dnsName", "otherAddresses",
                  "discoveredName", "macAddress", "sysName", "sysDescr", "sysObjectId",
                  "vendor", "serialNumber"
           FROM "NetworkDevice"
           WHERE "projectId" = $1
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_PROJECT_DEVICES)
    .fetch_all(pool)
    .await?;
    let rows = rows.iter().map(device_row).collect::<Result<Vec<_>, _>>()?;
    Ok(ProjectDeviceIndex::from_rows(&rows))
}

type IndexCache = HashMap<Uuid, (Instant, Arc<ProjectDeviceIndex>)>;

fn index_cache() -> &'static Mutex<IndexCache> {
    static CACHE: OnceLock<Mutex<IndexCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A project's devices, read at most once per [`PROJECT_DEVICE_INDEX_TTL`] in this process: a
/// burst of messages from many senders costs one read.
pub async fn project_device_index(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Arc<ProjectDeviceIndex>, sqlx::Error> {
    if let Some((read_at, index)) = index_cache().lock().get(&project_id) {
        if read_at.elapsed() < PROJECT_DEVICE_INDEX_TTL {
            return Ok(Arc::clone(index));
        }
    }
    let index = Arc::new(load_project_device_index(pool, project_id).await?);
    let mut cache = index_cache().lock();
    if cache.len() >= MAX_CACHED_PROJECTS {
        cache.retain(|_, (read_at, _)| read_at.elapsed() < PROJECT_DEVICE_INDEX_TTL);
        if cache.len() >= MAX_CACHED_PROJECTS {
            cache.clear();
        }
    }
    cache.insert(project_id, (Instant::now(), Arc::clone(&index)));
    Ok(index)
}

/// The device of a project a message names (`SyslogDeviceMatcher.findDeviceInProject`): `None`
/// when it names nothing a device could be found by, no device, or more than one. Most lines name
/// nobody, and do not read the project.
pub async fn find_syslog_device_in_project(
    pool: &PgPool,
    project_id: Uuid,
    identity: &SyslogDeviceIdentity,
    header_hostname: Option<&str>,
) -> Result<Option<SyslogDeviceAttribution>, sqlx::Error> {
    if !names_something(identity, header_hostname) {
        return Ok(None);
    }
    let index = project_device_index(pool, project_id).await?;
    if index.is_empty() {
        return Ok(None);
    }
    Ok(index.find(identity, header_hostname))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str) -> ProjectDeviceRow {
        ProjectDeviceRow {
            id: Uuid::new_v4(),
            project_id: Uuid::nil(),
            name: Some(name.to_string()),
            hostname: Some("10.0.0.1".to_string()),
            ..ProjectDeviceRow::default()
        }
    }

    fn identity() -> SyslogDeviceIdentity {
        SyslogDeviceIdentity::default()
    }

    /// A device of the probe at `address`, as the probe's lookup gives it.
    fn polled(row: &ProjectDeviceRow, address: &str) -> TrapCandidateDevice {
        TrapCandidateDevice {
            id: row.id,
            project_id: row.project_id,
            name: row.name.clone().unwrap_or_default(),
            hostname: address.to_string(),
            other_addresses: None,
            snmp_v3_context_name: None,
            snmp_engine_id: None,
            vendor: None,
            sys_object_id: None,
            sys_descr: None,
        }
    }

    fn ids(attribution: &SyslogAttribution) -> Vec<(Uuid, Option<Uuid>, &'static str)> {
        attribution
            .devices
            .iter()
            .map(|found| {
                (
                    found.device.id,
                    found.relay.as_ref().map(|relay| relay.id),
                    found.matched_by.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn a_relays_line_is_stored_on_the_device_it_names_and_a_devices_own_on_each_device_at_its_address(
    ) {
        let project = Uuid::new_v4();
        let controller = ProjectDeviceRow {
            project_id: project,
            hostname: Some("10.1.1.1".to_string()),
            ..row("UniFi Console")
        };
        let ap = ProjectDeviceRow {
            project_id: project,
            hostname: Some("10.1.1.20".to_string()),
            mac_address: Some("00:24:D7:AB:FB:3C".to_string()),
            sys_name: Some("lobby-ap".to_string()),
            ..row("Lobby AP")
        };
        let twin = ProjectDeviceRow {
            project_id: project,
            hostname: Some("10.1.1.1".to_string()),
            ..row("Console twin")
        };
        let index = Arc::new(ProjectDeviceIndex::from_rows(&[
            controller.clone(),
            ap.clone(),
            twin.clone(),
        ]));
        let index_of = |id: Uuid| (id == project).then(|| Arc::clone(&index));

        // The console passes on the access point's line: stored on the access point, the console
        // its relay, found by its MAC address.
        let names_the_ap = SyslogDeviceIdentity {
            mac_address: Some("00-24-d7-ab-fb-3c".to_string()),
            ..identity()
        };
        let relayed = attribute_from_source(
            &[polled(&controller, "10.1.1.1")],
            Some(project),
            "10.1.1.1",
            &names_the_ap,
            None,
            &index_of,
        );
        assert_eq!(
            ids(&relayed),
            vec![(ap.id, Some(controller.id), "mac-address")]
        );
        assert_eq!(relayed.unmatched_project_id, None);

        // A controller's name for a device it manages counts; a header's host name never does.
        let manages = SyslogDeviceIdentity {
            hostname: Some("lobby-ap".to_string()),
            managed_device: true,
            ..identity()
        };
        let named = attribute_from_source(
            &[polled(&controller, "10.1.1.1")],
            Some(project),
            "10.1.1.1",
            &manages,
            None,
            &index_of,
        );
        assert_eq!(ids(&named), vec![(ap.id, Some(controller.id), "hostname")]);
        let own = attribute_from_source(
            &[polled(&controller, "10.1.1.1")],
            Some(project),
            "10.1.1.1",
            &identity(),
            Some("lobby-ap"),
            &index_of,
        );
        assert_eq!(ids(&own), vec![(controller.id, None, "source-address")]);

        // Two devices of the probe at one address: the line is stored once for each.
        let both = attribute_from_source(
            &[polled(&controller, "10.1.1.1"), polled(&twin, "10.1.1.1")],
            Some(project),
            "10.1.1.1",
            &identity(),
            None,
            &index_of,
        );
        assert_eq!(
            ids(&both),
            vec![
                (controller.id, None, "source-address"),
                (twin.id, None, "source-address")
            ]
        );
        // Both naming the same device: stored once, on it.
        let once = attribute_from_source(
            &[polled(&controller, "10.1.1.1"), polled(&twin, "10.1.1.1")],
            Some(project),
            "10.1.1.1",
            &names_the_ap,
            None,
            &index_of,
        );
        assert_eq!(once.devices.len(), 1);
    }

    #[test]
    fn a_line_from_an_address_no_device_of_the_probe_has_goes_to_the_one_device_it_can_be() {
        let project = Uuid::new_v4();
        let site_a = ProjectDeviceRow {
            project_id: project,
            hostname: Some("192.168.1.1".to_string()),
            serial_number: Some("Q2XX-1".to_string()),
            ..row("Site A router")
        };
        let site_b = ProjectDeviceRow {
            project_id: project,
            hostname: Some("192.168.1.1".to_string()),
            ..row("Site B router")
        };
        let lone = ProjectDeviceRow {
            project_id: project,
            hostname: Some("10.9.9.9".to_string()),
            ..row("Lone switch")
        };
        let index = Arc::new(ProjectDeviceIndex::from_rows(&[
            site_a.clone(),
            site_b.clone(),
            lone.clone(),
        ]));
        let index_of = |id: Uuid| (id == project).then(|| Arc::clone(&index));
        let attribute = |address: &str, identity: &SyslogDeviceIdentity| {
            attribute_from_source(&[], Some(project), address, identity, None, &index_of)
        };

        // One device of the project at the address: that one.
        assert_eq!(
            ids(&attribute("10.9.9.9", &identity())),
            vec![(lone.id, None, "source-address")]
        );
        // Sites that reuse an address: neither by it, but the one the line names.
        let shared = attribute("192.168.1.1", &identity());
        assert!(shared.devices.is_empty());
        assert_eq!(shared.unmatched_project_id, Some(project));
        let serial = SyslogDeviceIdentity {
            serial_number: Some("q2xx-1".to_string()),
            ..identity()
        };
        assert_eq!(
            ids(&attribute("192.168.1.1", &serial)),
            vec![(site_a.id, None, "serial-number")]
        );
        // A global probe has no project to ask: nobody's.
        let nobody = attribute_from_source(&[], None, "10.9.9.9", &identity(), None, &index_of);
        assert_eq!(nobody, SyslogAttribution::default());
    }

    #[test]
    fn a_mac_address_is_read_as_node_read_it() {
        assert_eq!(
            normalize_mac(Some(" 00-24-D7-AB-FB-3C ")).as_deref(),
            Some("00:24:d7:ab:fb:3c")
        );
        assert_eq!(
            normalize_mac(Some("0x0024.d7ab.fb3c")).as_deref(),
            Some("00:24:d7:ab:fb:3c")
        );
        assert_eq!(normalize_mac(Some("00:24:d7:ab:fb")), None);
        assert_eq!(normalize_mac(Some("00:24:d7:ab:fb:3g")), None);
        assert_eq!(normalize_mac(Some("")), None);
        assert_eq!(normalize_mac(None), None);
    }

    #[test]
    fn a_name_is_matched_whole_or_without_its_domain_and_only_when_it_is_one_devices() {
        let core = ProjectDeviceRow {
            dns_name: Some("SW-Core-1.example.com.".to_string()),
            ..row("Core Switch")
        };
        let edge = ProjectDeviceRow {
            sys_name: Some("edge".to_string()),
            hostname: Some("edge-1.example.com".to_string()),
            ..row("Edge")
        };
        let twin_a = row("twin");
        let twin_b = row("twin");
        let index = ProjectDeviceIndex::from_rows(&[core.clone(), edge.clone(), twin_a, twin_b]);

        let by_name = |name: &str| {
            index
                .find(&identity(), Some(name))
                .map(|found| found.device.id)
        };
        assert_eq!(by_name("sw-core-1"), Some(core.id));
        assert_eq!(by_name("sw-core-1.other.net"), Some(core.id));
        assert_eq!(by_name("SW-CORE-1.EXAMPLE.COM"), Some(core.id));
        // The name it was registered by is a name too.
        assert_eq!(by_name("edge-1"), Some(edge.id));
        assert_eq!(by_name("edge"), Some(edge.id));
        // Two devices called twin: neither.
        assert_eq!(by_name("twin"), None);
        // Names that name nobody, and addresses, are no names.
        assert_eq!(by_name("localhost"), None);
        let found = index.find(&identity(), Some("core switch"));
        assert_eq!(
            found.map(|found| found.matched_by),
            Some(SyslogDeviceMatchKind::Hostname)
        );
    }

    #[test]
    fn what_cannot_be_mistaken_comes_before_a_name() {
        let by_mac = ProjectDeviceRow {
            mac_address: Some("00:24:D7:AB:FB:3C".to_string()),
            ..row("ap-1")
        };
        let by_serial = ProjectDeviceRow {
            serial_number: Some("sg12abc".to_string()),
            ..row("ap-2")
        };
        let by_address = ProjectDeviceRow {
            hostname: Some("2001:DB8::10".to_string()),
            other_addresses: Some("192.0.2.7, 192.0.2.8".to_string()),
            ..row("ap-3")
        };
        let index =
            ProjectDeviceIndex::from_rows(&[by_mac.clone(), by_serial.clone(), by_address.clone()]);

        let found = index.find(
            &SyslogDeviceIdentity {
                mac_address: Some("0024.d7ab.fb3c".to_string()),
                hostname: Some("ap-2".to_string()),
                ..identity()
            },
            None,
        );
        assert_eq!(
            found.map(|found| (found.device.id, found.matched_by)),
            Some((by_mac.id, SyslogDeviceMatchKind::MacAddress))
        );
        let found = index.find(
            &SyslogDeviceIdentity {
                serial_number: Some(" SG12ABC ".to_string()),
                ..identity()
            },
            Some("ap-1"),
        );
        assert_eq!(
            found.map(|found| (found.device.id, found.matched_by)),
            Some((by_serial.id, SyslogDeviceMatchKind::SerialNumber))
        );
        // An address in the header's place, in any spelling.
        for address in ["2001:db8::10", "2001:0db8:0:0:0:0:0:10", "192.0.2.8"] {
            let found = index.find(&identity(), Some(address));
            assert_eq!(
                found.map(|found| (found.device.id, found.matched_by)),
                Some((by_address.id, SyslogDeviceMatchKind::Address)),
                "{address}"
            );
        }
        // Three devices at 10.0.0.1: an address many devices share is nobody's.
        assert_eq!(index.find(&identity(), Some("10.0.0.1")), None);
    }

    #[test]
    fn a_device_carries_its_vendor_text() {
        let mikrotik = ProjectDeviceRow {
            sys_object_id: Some("1.3.6.1.4.1.14988.1".to_string()),
            sys_descr: Some("RouterOS RB4011iGS+".to_string()),
            ..row("gw")
        };
        let index = ProjectDeviceIndex::from_rows(&[mikrotik]);
        let found = index.find(&identity(), Some("gw"));
        assert_eq!(
            found.map(|found| found.device.vendor_text).as_deref(),
            Some("MikroTik RouterOS RB4011iGS+")
        );
    }

    #[test]
    fn a_message_that_names_nothing_reads_no_project() {
        assert!(!names_something(&identity(), None));
        assert!(!names_something(&identity(), Some("")));
        assert!(names_something(&identity(), Some("gw")));
        assert!(names_something(
            &SyslogDeviceIdentity {
                serial_number: Some("X".to_string()),
                ..identity()
            },
            None
        ));

        // attribute_from_source with missing project index attributes directly by source address.
        let pid = Uuid::new_v4();
        let dev = TrapCandidateDevice {
            id: Uuid::new_v4(),
            project_id: pid,
            name: "edge-1".to_string(),
            hostname: "10.0.0.1".to_string(),
            other_addresses: None,
            snmp_v3_context_name: None,
            snmp_engine_id: None,
            vendor: None,
            sys_object_id: None,
            sys_descr: None,
        };
        let attr = attribute_from_source(
            std::slice::from_ref(&dev),
            Some(pid),
            "10.0.0.1",
            &identity(),
            Some("edge-1"),
            &|_| None,
        );
        assert_eq!(attr.devices.len(), 1);
        assert_eq!(attr.devices[0].device.id, dev.id);
        assert_eq!(
            attr.devices[0].matched_by,
            SyslogDeviceMatchKind::SourceAddress
        );
    }
}
