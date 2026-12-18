//! The hosts an import makes devices of, and the devices it makes of them: what a discovery
//! scan found (`DiscoveredDeviceBuilder`, `SnmpScanConfigUtil`), and what a router's ARP table
//! or a network controller reported (`DiscoveredEndpointDeviceBuilder`).

use super::details::{details_for_import, list_entries, normalize_discovered_value, DetailsScan};
use super::details::{HARDWARE_FIELDS, MAX_ADDRESS_LENGTH};
use super::names::{
    choose_device_name, cut, name_with_address, normalize_dns_name, normalize_netbios_name,
    DeviceNameChoice, DeviceNameFacts, DeviceNameSource, MAX_DEVICE_NAME_LENGTH,
};
use crate::infra_jobs::discovery_scans::DISCOVERY_SCAN_STARTED_MESSAGE;
use chrono::{DateTime, Utc};
use ou_db_pg::PgRow;
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// The longest description a device is made with (`MAX_DEVICE_DESCRIPTION_LENGTH`).
const MAX_DEVICE_DESCRIPTION_LENGTH: usize = 500;

/// A host as a scan stores it (`DiscoveredNetworkDevice`), cleaned by [`normalize_hosts`].
pub type DiscoveredHost = Map<String, Value>;

/// A host's field, when it is text.
pub fn host_text<'a>(host: &'a DiscoveredHost, field: &str) -> Option<&'a str> {
    host.get(field).and_then(Value::as_str)
}

/// A host's address.
pub fn host_address(host: &DiscoveredHost) -> &str {
    host_text(host, "ipAddress").unwrap_or_default()
}

/// `normalizeDiscoveredHosts`: the stored hosts with only the names and hardware that read as
/// such, every record of one address saying it is registered when one of them does.
pub fn normalize_hosts(hosts: &Value) -> Vec<DiscoveredHost> {
    let mut cleaned: Vec<DiscoveredHost> = hosts
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .map(|host| {
            let mut host = host.clone();
            let address = match host.get("ipAddress") {
                None | Some(Value::Null) => String::new(),
                Some(address) => js::trim(&js::to_string(address)).to_string(),
            };
            host.insert("ipAddress".to_string(), json!(address));
            if host.get("sysName").is_some_and(|name| !name.is_string()) {
                host.insert("sysName".to_string(), json!(""));
            }
            let names = [
                (
                    "dnsHostname",
                    normalize_dns_name(host_text(&host, "dnsHostname")),
                ),
                (
                    "netbiosName",
                    normalize_netbios_name(host_text(&host, "netbiosName")),
                ),
            ];
            let hardware = HARDWARE_FIELDS.map(|field| {
                (
                    field,
                    normalize_discovered_value(field, host_text(&host, field)),
                )
            });
            for (field, value) in names.into_iter().chain(hardware) {
                match value {
                    Some(value) => host.insert(field.to_string(), json!(value)),
                    None => host.remove(field),
                };
            }
            host
        })
        .collect();
    let is_registered =
        |host: &DiscoveredHost| host.get("isAlreadyRegistered") == Some(&Value::Bool(true));
    let registered: Vec<String> = cleaned
        .iter()
        .filter(|host| is_registered(host))
        .map(|host| host_address(host).to_string())
        .filter(|address| !address.is_empty())
        .collect();
    for host in &mut cleaned {
        if registered
            .iter()
            .any(|address| address == host_address(host))
        {
            host.insert("isAlreadyRegistered".to_string(), Value::Bool(true));
        }
    }
    cleaned
}

/// Whether a host's address can be a device's: there, and not too long to be one.
pub fn has_usable_address(host: &DiscoveredHost) -> bool {
    let address = host_address(host);
    !address.is_empty() && js::length(address) <= MAX_ADDRESS_LENGTH
}

/// Whether a host answered ping and not SNMP (`isPingOnlyDiscoveredHost`).
pub fn is_ping_only(host: &DiscoveredHost) -> bool {
    host.get("snmpReachable") == Some(&Value::Bool(false))
}

/// `chooseDiscoveredHostName`.
pub fn choose_host_name(host: &DiscoveredHost, use_short_names: bool) -> Option<DeviceNameChoice> {
    choose_device_name(
        DeviceNameFacts {
            system_name: host_text(host, "sysName"),
            netbios_name: host_text(host, "netbiosName"),
            dns_name: host_text(host, "dnsHostname"),
            address: host_text(host, "ipAddress"),
        },
        use_short_names,
    )
}

/// The name a device made of `host` is given (`buildDeviceName`).
pub fn device_name(host: &DiscoveredHost, use_short_names: bool) -> String {
    choose_host_name(host, use_short_names)
        .map(|choice| cut(&choice.name, MAX_DEVICE_NAME_LENGTH))
        .unwrap_or_default()
}

/// What it is called when another device has that name (`buildFallbackDeviceName`).
pub fn fallback_device_name(host: &DiscoveredHost, use_short_names: bool) -> String {
    name_with_address(&device_name(host, use_short_names), host_address(host))
}

/// A discovered device's list row, as an import keeps it on the host
/// (`DiscoveredDeviceImportFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EndpointFacts {
    /// The row.
    pub endpoint_id: String,
    /// What the list calls it.
    pub name: String,
    /// Its MAC.
    pub mac_address: String,
    /// The site it was seen in.
    pub site_id: Option<Uuid>,
    /// The probe that polls the switch it was seen on.
    pub probe_id: Option<Uuid>,
    /// Who made it.
    pub vendor: Option<String>,
    /// What its controller calls it.
    pub hostname: Option<String>,
}

/// Text that is not blank (`optionalText`).
fn given(value: Option<&Value>) -> Option<String> {
    value
        .and_then(Value::as_str)
        .filter(|text| !js::trim(text).is_empty())
        .map(str::to_string)
}

impl EndpointFacts {
    /// `readDiscoveredDeviceImportFacts`, off the host's `discoveredDevice`.
    pub fn of(host: &DiscoveredHost) -> Option<Self> {
        let facts = host.get("discoveredDevice")?.as_object()?;
        let id = |key: &str| given(facts.get(key)).and_then(|id| Uuid::parse_str(&id).ok());
        Some(Self {
            endpoint_id: given(facts.get("endpointId"))?,
            name: given(facts.get("name")).unwrap_or_default(),
            mac_address: given(facts.get("macAddress")).unwrap_or_default(),
            site_id: id("siteId"),
            probe_id: id("probeId"),
            vendor: given(facts.get("vendor")),
            hostname: given(facts.get("hostname")),
        })
    }

    /// The host an import keeps of it.
    pub fn to_host(&self, address: &str) -> DiscoveredHost {
        let mut facts = Map::new();
        let mut put = |key: &str, value: Option<String>| {
            if let Some(value) = value {
                facts.insert(key.to_string(), json!(value));
            }
        };
        put("endpointId", Some(self.endpoint_id.clone()));
        put("name", Some(self.name.clone()));
        put("macAddress", Some(self.mac_address.clone()));
        put("siteId", self.site_id.map(|id| id.to_string()));
        put("probeId", self.probe_id.map(|id| id.to_string()));
        put("vendor", self.vendor.clone());
        put("hostname", self.hostname.clone());
        let mut host = DiscoveredHost::new();
        host.insert("ipAddress".to_string(), json!(address));
        host.insert("discoveredDevice".to_string(), Value::Object(facts));
        host
    }
}

/// A device already in the list that an import gives a monitor (`ExistingDeviceFacts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExistingDevice {
    /// The device.
    pub device_id: Uuid,
    /// Its name.
    pub name: String,
}

impl ExistingDevice {
    /// `existingDeviceOf`.
    pub fn of(host: &DiscoveredHost) -> Option<Self> {
        let facts = host.get("existingDevice")?.as_object()?;
        let device_id = Uuid::parse_str(facts.get("deviceId")?.as_str()?).ok()?;
        Some(Self {
            device_id,
            name: facts
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    /// The host an import keeps of it.
    pub fn to_host(&self, address: &str) -> DiscoveredHost {
        let mut host = DiscoveredHost::new();
        host.insert("ipAddress".to_string(), json!(address));
        host.insert(
            "existingDevice".to_string(),
            json!({ "deviceId": self.device_id.to_string(), "name": self.name }),
        );
        host
    }
}

/// The device columns a scan's SNMP credentials fill (`DiscoveryScanSnmpConfig`).
const SNMP_TEXT_COLUMNS: [&str; 7] = [
    "snmpCommunityString",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
];

/// `SnmpScanConfigUtil.toStoredVersion`: `V1`, `V2c` or `V3`, whichever way it was written.
fn stored_version(value: Option<&str>) -> &'static str {
    match js::trim(value.unwrap_or_default()).to_lowercase().as_str() {
        "3" | "v3" => "V3",
        "1" | "v1" => "V1",
        _ => "V2c",
    }
}

/// `normalizeConfig`: one set of credentials, as the device columns it fills.
fn snmp_columns(config: &Map<String, Value>) -> Map<String, Value> {
    let mut columns = Map::new();
    let version = stored_version(config.get("snmpVersion").and_then(Value::as_str));
    columns.insert("snmpVersion".to_string(), json!(version));
    for column in SNMP_TEXT_COLUMNS {
        let text = config
            .get(column)
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|text| !text.is_empty());
        if let Some(text) = text {
            columns.insert(column.to_string(), json!(text));
        }
    }
    let port = config.get("snmpPort").map(js::to_number);
    if let Some(port) = port.filter(|port| port.fract() == 0.0 && (1.0..=65535.0).contains(port)) {
        columns.insert("snmpPort".to_string(), json!(port as u32));
    }
    columns
}

/// The columns of a scan an import reads (`DISCOVERY_IMPORT_SCAN_SELECT`), its hosts and
/// credentials with it.
pub const SCAN_COLUMNS: [&str; 24] = [
    "_id",
    "projectId",
    "name",
    "cidr",
    "status",
    "statusMessage",
    "startedAt",
    "completedAt",
    "version",
    "respondedHostCount",
    "autoImportProcessedAt",
    "probeId",
    "useShortDeviceNames",
    "discoveredDevices",
    "snmpConfigs",
    "snmpVersion",
    "snmpPort",
    "snmpCommunityString",
    "snmpV3SecurityLevel",
    "snmpV3Username",
    "snmpV3AuthProtocol",
    "snmpV3AuthKey",
    "snmpV3PrivProtocol",
    "snmpV3PrivKey",
];

/// A discovery scan an import reads its hosts from.
#[derive(Clone)]
pub struct ImportScan {
    /// The scan.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The probe that ran it.
    pub probe_id: Option<Uuid>,
    /// The name a person gave it.
    pub name: Option<String>,
    /// What it sweeps.
    pub cidr: Option<String>,
    /// Where it is.
    pub status: Option<String>,
    /// What it says of itself.
    pub status_message: Option<String>,
    /// When its run started.
    pub started_at: Option<DateTime<Utc>>,
    /// When its run finished.
    pub completed_at: Option<DateTime<Utc>>,
    /// How many times it was written.
    pub version: Option<i64>,
    /// How many hosts answered it.
    pub responded_host_count: Option<i64>,
    /// Whether the project's auto import rules looked at its results.
    pub is_auto_import_processed: bool,
    /// Whether its devices go by their host name alone.
    pub use_short_device_names: bool,
    /// Its hosts, cleaned.
    pub hosts: Vec<DiscoveredHost>,
    /// Its credentials by id, the first what a host that names none answered to.
    snmp: Vec<(String, Map<String, Value>)>,
}

impl std::fmt::Debug for ImportScan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Its credentials stay out of every log.
        f.debug_struct("ImportScan")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("status", &self.status)
            .field("hosts", &self.hosts.len())
            .finish_non_exhaustive()
    }
}

/// A moment as the record service hands a row's column over.
fn moment(value: Option<&Value>) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(value?.as_str()?)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

impl ImportScan {
    /// A scan's row, read through the records' service with [`SCAN_COLUMNS`].
    pub fn of_row(row: &PgRow) -> Option<Self> {
        let text = |column: &str| row.get(column).and_then(Value::as_str).map(str::to_string);
        let id = |column: &str| text(column).and_then(|id| Uuid::parse_str(&id).ok());
        let configs: Vec<&Map<String, Value>> = row
            .get("snmpConfigs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object)
            .collect();
        // `SnmpScanConfigUtil.resolve`: its list of credentials, or the one set on the row.
        let snmp = if configs.is_empty() {
            vec![("legacy".to_string(), snmp_columns(row))]
        } else {
            configs
                .iter()
                .enumerate()
                .map(|(index, config)| {
                    let id = given(config.get("id"))
                        .map(|id| js::trim(&id).to_string())
                        .unwrap_or_else(|| format!("config-{}", index + 1));
                    (id, snmp_columns(config))
                })
                .collect()
        };
        Some(Self {
            id: id("_id")?,
            project_id: id("projectId")?,
            probe_id: id("probeId"),
            name: text("name"),
            cidr: text("cidr"),
            status: text("status"),
            status_message: text("statusMessage"),
            started_at: moment(row.get("startedAt")),
            completed_at: moment(row.get("completedAt")),
            version: row.get("version").and_then(Value::as_i64),
            responded_host_count: row.get("respondedHostCount").and_then(Value::as_i64),
            is_auto_import_processed: row
                .get("autoImportProcessedAt")
                .is_some_and(|at| !at.is_null()),
            use_short_device_names: row.get("useShortDeviceNames") == Some(&Value::Bool(true)),
            hosts: row
                .get("discoveredDevices")
                .map(normalize_hosts)
                .unwrap_or_default(),
            snmp,
        })
    }

    /// Whether its claimed run has reported nothing yet: its hosts are the run before's
    /// (`isDiscoveryScanWaitingForFirstReport`).
    pub fn is_waiting_for_first_report(&self) -> bool {
        self.status.as_deref() == Some("In Progress")
            && self.status_message.as_deref() == Some(DISCOVERY_SCAN_STARTED_MESSAGE)
    }

    /// When it read its hosts: the later of its run's start and end (`getScanReadTime`).
    pub fn read_at(&self) -> Option<DateTime<Utc>> {
        self.completed_at.max(self.started_at)
    }

    /// The scan as the discovered details name it.
    pub fn details(&self, read_at: Option<DateTime<Utc>>) -> DetailsScan<'_> {
        DetailsScan {
            id: self.id,
            name: self.name.as_deref(),
            cidr: self.cidr.as_deref(),
            read_at,
        }
    }

    /// The credentials a host answered to (`SnmpScanConfigUtil.resolveForHost`).
    fn snmp_of(&self, host: &DiscoveredHost) -> Option<&Map<String, Value>> {
        let wanted = host_text(host, "snmpConfigId");
        self.snmp
            .iter()
            .find(|(id, _)| Some(id.as_str()) == wanted)
            .or_else(|| self.snmp.first())
            .map(|(_, columns)| columns)
    }
}

/// What an import or a rule says of the devices made of a scan's hosts.
#[derive(Debug, Clone, Copy, Default)]
pub struct ScanDeviceOptions {
    /// Whether each polls what its maker's template reads.
    pub apply_vendor_template: bool,
    /// The OID template each polls.
    pub oid_template_id: Option<Uuid>,
    /// How often each is polled.
    pub polling_interval_in_minutes: Option<i64>,
}

/// The device made of a host a scan found (`buildNetworkDeviceFromDiscoveredHost`).
pub fn device_of_scan_host(
    host: &DiscoveredHost,
    scan: &ImportScan,
    name: Option<&str>,
    options: ScanDeviceOptions,
) -> PgRow {
    let mut device = PgRow::new();
    let mut put = |column: &str, value: Value| {
        device.insert(column.to_string(), value);
    };
    let name = name.map_or_else(
        || device_name(host, scan.use_short_device_names),
        str::to_string,
    );
    put("projectId", json!(scan.project_id.to_string()));
    if let Some(choice) = choose_host_name(host, false).filter(|_| !name.is_empty()) {
        put("discoveredNameSource", json!(choice.source.as_str()));
        put("discoveredName", json!(name));
    }
    put("name", json!(name));
    put("hostname", json!(host_address(host)));
    if let Some(dns_name) = normalize_dns_name(host_text(host, "dnsHostname")) {
        put("dnsName", json!(dns_name));
    }
    if let Some(description) = host_text(host, "sysDescr").filter(|text| !text.is_empty()) {
        put(
            "description",
            json!(cut(description, MAX_DEVICE_DESCRIPTION_LENGTH)),
        );
    }
    if let Some(details) = details_for_import(host, &scan.details(scan.read_at())) {
        put("discoveredDetails", Value::Object(details));
    }
    put("monitoringMethod", json!("Probe"));
    if let Some(probe_id) = scan.probe_id {
        put("probeId", json!(probe_id.to_string()));
    }
    put("isPollingEnabled", Value::Bool(true));
    if let Some(minutes) = options.polling_interval_in_minutes.filter(|m| *m >= 1) {
        put("pollingIntervalInMinutes", json!(minutes));
    }
    if is_ping_only(host) {
        return device;
    }
    if let Some(template_id) = options.oid_template_id {
        put("oidTemplateId", json!(template_id.to_string()));
    }
    if options.apply_vendor_template {
        put("autoApplyVendorHealthTemplate", Value::Bool(true));
    }
    for (column, value) in scan.snmp_of(host).into_iter().flatten() {
        put(column, value.clone());
    }
    device
}

/// What an import says of the devices made of discovered ones.
#[derive(Debug, Clone, Copy, Default)]
pub struct EndpointDeviceOptions {
    /// How often each is polled.
    pub polling_interval_in_minutes: i64,
    /// What they are.
    pub network_device_role_id: Option<Uuid>,
    /// The SNMP credentials they answer to.
    pub snmp_credential_profile_id: Option<Uuid>,
    /// Whether each polls what its maker's template reads.
    pub apply_vendor_template: bool,
}

/// The device made of a discovered device (`buildNetworkDeviceFromDiscoveredDevice`).
pub fn device_of_endpoint(
    project_id: Uuid,
    address: &str,
    facts: &EndpointFacts,
    name: Option<&str>,
    options: EndpointDeviceOptions,
    now: DateTime<Utc>,
) -> PgRow {
    let mut device = PgRow::new();
    let mut put = |column: &str, value: Value| {
        device.insert(column.to_string(), value);
    };
    let address = js::trim(address);
    let name = [name.unwrap_or_default(), facts.name.as_str(), address]
        .into_iter()
        .find(|name| !name.is_empty())
        .unwrap_or_default();
    let name = cut(js::trim(name), MAX_DEVICE_NAME_LENGTH);
    put("projectId", json!(project_id.to_string()));
    put("hostname", json!(address));
    if name == address {
        put(
            "discoveredNameSource",
            json!(DeviceNameSource::Address.as_str()),
        );
        put("discoveredName", json!(name));
    }
    put("name", json!(name));
    if !facts.mac_address.is_empty() {
        put("macAddress", json!(facts.mac_address));
        put("isMacAddressLearned", Value::Bool(true));
    }
    let listed_as = if facts.name.is_empty() {
        address
    } else {
        facts.name.as_str()
    };
    let entries = list_entries(
        &facts.endpoint_id,
        listed_as,
        facts.vendor.as_deref(),
        facts.hostname.as_deref(),
        now,
    );
    if !entries.is_empty() {
        put("discoveredDetails", Value::Object(entries));
    }
    let ids = [
        ("siteId", facts.site_id),
        ("probeId", facts.probe_id),
        ("networkDeviceRoleId", options.network_device_role_id),
        (
            "snmpCredentialProfileId",
            options.snmp_credential_profile_id,
        ),
    ];
    for (column, id) in ids {
        if let Some(id) = id {
            put(column, json!(id.to_string()));
        }
    }
    put("monitoringMethod", json!("Probe"));
    put("isPollingEnabled", Value::Bool(true));
    put(
        "pollingIntervalInMinutes",
        json!(options.polling_interval_in_minutes),
    );
    if options.apply_vendor_template {
        put("autoApplyVendorHealthTemplate", Value::Bool(true));
    }
    device
}

/// What a discovered device is called when another device has its name
/// (`buildDiscoveredDeviceFallbackName`).
pub fn fallback_endpoint_name(facts: &EndpointFacts, address: &str) -> String {
    let address = js::trim(address);
    let name = js::trim(&facts.name);
    if name.is_empty() || name == address {
        return cut(address, MAX_DEVICE_NAME_LENGTH);
    }
    name_with_address(name, address)
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn scan() -> Result<ImportScan, Box<dyn std::error::Error>> {
        let row = json!({
            "_id": Uuid::from_u128(5).to_string(),
            "projectId": Uuid::from_u128(2).to_string(),
            "probeId": Uuid::from_u128(3).to_string(),
            "cidr": "10.0.0.0/24",
            "completedAt": "2026-12-01T10:00:00.000Z",
            "startedAt": "2026-12-01T09:00:00.000Z",
            "snmpConfigs": [
                { "id": "a", "snmpVersion": "V2c", "snmpCommunityString": " public ", "snmpPort": "161" },
                { "id": "b", "snmpVersion": "v3", "snmpV3Username": "ops", "snmpV3AuthKey": "k" }
            ],
            "discoveredDevices": [
                { "ipAddress": " 10.0.0.9 ", "sysName": "core-1.example.com", "sysDescr": "IOS", "snmpReachable": true, "snmpConfigId": "b" },
                { "ipAddress": "10.0.0.7", "snmpReachable": false, "dnsHostname": "ap-7.example.com." },
                "not a host"
            ]
        });
        let row = row.as_object().ok_or("the row is an object")?;
        Ok(ImportScan::of_row(row).ok_or("the row is a scan")?)
    }

    #[test]
    fn a_device_is_made_with_the_credentials_its_host_answered_to() -> TestResult {
        let scan = scan()?;
        assert_eq!(scan.hosts.len(), 2);
        let options = ScanDeviceOptions {
            apply_vendor_template: true,
            polling_interval_in_minutes: Some(10),
            ..ScanDeviceOptions::default()
        };
        let device = device_of_scan_host(&scan.hosts[0], &scan, None, options);
        for (column, value) in [
            ("name", json!("core-1.example.com")),
            ("discoveredName", json!("core-1.example.com")),
            ("discoveredNameSource", json!("system-name")),
            ("hostname", json!("10.0.0.9")),
            ("probeId", json!(Uuid::from_u128(3).to_string())),
            ("pollingIntervalInMinutes", json!(10)),
            ("autoApplyVendorHealthTemplate", json!(true)),
            ("snmpVersion", json!("V3")),
            ("snmpV3Username", json!("ops")),
            ("snmpV3AuthKey", json!("k")),
        ] {
            assert_eq!(device.get(column), Some(&value), "{column}");
        }
        assert!(!device.contains_key("snmpCommunityString"));
        assert_eq!(
            device["discoveredDetails"]["foundBy"]["readAt"],
            json!("2026-12-01T10:00:00.000Z")
        );
        // One that answered ping alone is checked by ping: it answered to no credentials.
        let device = device_of_scan_host(&scan.hosts[1], &scan, None, options);
        assert_eq!(device.get("dnsName"), Some(&json!("ap-7.example.com")));
        assert!(!device.contains_key("snmpVersion"));
        assert!(!device.contains_key("autoApplyVendorHealthTemplate"));
        Ok(())
    }

    #[test]
    fn a_discovered_device_is_made_where_it_was_seen() {
        let facts = EndpointFacts {
            endpoint_id: "e1".to_string(),
            name: "10.0.0.8".to_string(),
            mac_address: "aa:bb:cc:dd:ee:ff".to_string(),
            site_id: Some(Uuid::from_u128(4)),
            vendor: Some("Zebra".to_string()),
            ..EndpointFacts::default()
        };
        let host = facts.to_host("10.0.0.8");
        assert_eq!(EndpointFacts::of(&host).as_ref(), Some(&facts));
        let device = device_of_endpoint(
            Uuid::from_u128(2),
            "10.0.0.8",
            &facts,
            None,
            EndpointDeviceOptions {
                polling_interval_in_minutes: 5,
                ..EndpointDeviceOptions::default()
            },
            Utc::now(),
        );
        assert_eq!(device.get("discoveredNameSource"), Some(&json!("address")));
        assert_eq!(device.get("isMacAddressLearned"), Some(&json!(true)));
        assert_eq!(
            device.get("siteId"),
            Some(&json!(Uuid::from_u128(4).to_string()))
        );
        assert_eq!(
            device["discoveredDetails"]["vendor"]["value"],
            json!("Zebra")
        );
        assert_eq!(fallback_endpoint_name(&facts, "10.0.0.8"), "10.0.0.8");
    }
}
