//! What is known of a network device, as its item in the asset inventory says it: its names and
//! addresses, who made it, its model, its software, its type and its place (Node's
//! `NetworkDeviceAssetFacts` and `describeNetworkDevice`).
//!
//! Each comes from the best word on it. What a person saved stands. What the device's own poll
//! read stands until discovery reads something newer. What is not known that way comes from
//! discovery, then from the controller the device is managed with, then from the device's
//! description of itself.

use crate::network_controller::inventory::stored_reading;
use crate::network_controller::meraki::normalize_mac;
use crate::network_controller_device_add::role_key_of;
use crate::network_device_role::{classify_device_role, is_under, role_label, DeviceRoleSignals};
use crate::network_import::names::{
    choose_device_name, normalize_dns_name, DeviceNameFacts, DeviceNameSource,
};
use crate::network_manufacturer::{given, ManufacturerInputs};
use crate::system_description::{
    meraki_firmware_release, meraki_operating_system, parse_system_description,
};
use ou_model_hooks::js;
use ou_telemetry::entity_registry::MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::net::IpAddr;

/// What the facts of a device `r` are read from, each with the SQL that reads it.
pub(crate) const DEVICE_VALUES: [(&str, &str); 20] = [
    ("name", r#"r."name""#),
    ("hostname", r#"r."hostname""#),
    ("dnsName", r#"r."dnsName""#),
    ("sysName", r#"r."sysName""#),
    ("discoveredName", r#"r."discoveredName""#),
    ("discoveredNameSource", r#"r."discoveredNameSource""#),
    ("macAddress", r#"r."macAddress""#),
    ("vendor", r#"r."vendor""#),
    ("deviceModel", r#"r."deviceModel""#),
    ("serialNumber", r#"r."serialNumber""#),
    ("firmwareVersion", r#"r."firmwareVersion""#),
    ("softwareVersion", r#"r."softwareVersion""#),
    ("sysDescr", r#"r."sysDescr""#),
    ("sysObjectId", r#"r."sysObjectId""#),
    ("sysLocation", r#"r."sysLocation""#),
    ("lastSnmpSeenAt", r#"r."lastSnmpSeenAt""#),
    ("discoveredDetails", r#"r."discoveredDetails""#),
    (
        "siteName",
        r#"(SELECT s."name" FROM "NetworkSite" AS s WHERE s."_id" = r."siteId" AND s."deletedAt" IS NULL)"#,
    ),
    (
        "roleKey",
        r#"(SELECT s."key" FROM "NetworkDeviceRole" AS s WHERE s."_id" = r."networkDeviceRoleId" AND s."deletedAt" IS NULL)"#,
    ),
    (
        "roleName",
        r#"(SELECT s."name" FROM "NetworkDeviceRole" AS s WHERE s."_id" = r."networkDeviceRoleId" AND s."deletedAt" IS NULL)"#,
    ),
];

/// A project's names for its device roles, by the role's key in lower case
/// (`buildDeviceRoleIndex`).
pub(crate) type RoleNames = HashMap<String, String>;

/// The systems a maker's object identifier tells (`VENDOR_IDENTITIES`).
const SYSTEMS_BY_OBJECT_ID: [(&str, &str); 3] = [
    ("1.3.6.1.4.1.12356.101", "FortiOS"),
    ("1.3.6.1.4.1.14988", "RouterOS"),
    ("1.3.6.1.4.1.2604.5", "Sophos Firewall OS"),
];

/// What an SNMP agent answers as its place when nobody told it one (`PLACEHOLDER_LOCATIONS`).
const PLACEHOLDER_LOCATIONS: [&str; 13] = [
    "sitting on the dock of the bay",
    "unknown",
    "(unknown)",
    "none",
    "(none)",
    "null",
    "(null)",
    "n/a",
    "-",
    "not set",
    "not configured",
    "location",
    "default location",
];

fn is_ip_address(text: &str) -> bool {
    text.parse::<IpAddr>().is_ok()
}

/// A device's record, and what its polls, its discovery and its controller read of it
/// (`getNetworkDeviceEffectiveInputs`).
struct Device<'a> {
    record: &'a Map<String, Value>,
    readings: ManufacturerInputs<'a>,
}

impl<'a> Device<'a> {
    fn column(&self, column: &str) -> Option<&'a str> {
        given(self.record.get(column).and_then(Value::as_str))
    }

    /// What discovery read as `field`.
    fn discovered(&self, field: &str) -> Option<&'a str> {
        self.readings.discovered(field).map(|(value, _)| value)
    }

    /// What the controller the device is managed with says as `field`.
    fn controller(&self, field: &str) -> Option<&'a str> {
        let (reading, _) = stored_reading(self.readings.details, "controller")?;
        given(reading.get("values")?.get(field)?.as_str())
    }

    /// `column`, or what discovery read since the last poll as `field`.
    fn answered(&self, column: &str, field: &str) -> Option<&'a str> {
        self.readings.answered(self.column(column), field)
    }

    /// The name discovery made the device with, when it came from `source`
    /// (`discoveredNameFrom`).
    fn imported_name(&self, source: DeviceNameSource) -> Option<&'a str> {
        (DeviceNameSource::read(self.column("discoveredNameSource")) == Some(source))
            .then(|| self.column("discoveredName"))
            .flatten()
    }

    /// `getDnsNameFact`: saved, else the name it is polled at, else what discovery found.
    fn dns_name(&self) -> Option<String> {
        self.column("dnsName")
            .map(str::to_string)
            .or_else(|| {
                let polled = self.column("hostname")?;
                (!is_ip_address(polled)).then(|| normalize_dns_name(Some(polled)))?
            })
            .or_else(|| self.discovered("dnsName").map(str::to_string))
    }

    /// `getHostnameFact`: the name the device goes by, never its address and never the name its
    /// record was given here.
    fn hostname(&self, dns_name: Option<&str>) -> Option<String> {
        let facts = DeviceNameFacts {
            system_name: self
                .answered("sysName", "sysName")
                .or_else(|| self.imported_name(DeviceNameSource::SystemName)),
            netbios_name: self
                .imported_name(DeviceNameSource::NetbiosName)
                .or_else(|| self.discovered("netbiosName")),
            dns_name: dns_name.or_else(|| self.imported_name(DeviceNameSource::DnsName)),
            address: None,
        };
        choose_device_name(facts, false)
            .map(|choice| choice.name)
            .or_else(|| self.controller("name").map(str::to_string))
            .or_else(|| self.discovered("clientName").map(str::to_string))
    }

    /// `getIpAddressFact`: the address it is polled at, else what its name resolved to, else its
    /// controller's word.
    fn ip_address(&self) -> Option<&'a str> {
        self.column("hostname")
            .filter(|polled| is_ip_address(polled))
            .or_else(|| self.discovered("ipAddress"))
            .or_else(|| self.controller("ipAddress"))
    }

    /// As OpenTelemetry writes one, `AC-DE-48-23-45-67` (`toOtelMacAddress`). What a person typed
    /// that is none stays as it is.
    fn mac_address(&self) -> Option<String> {
        let mac = self
            .column("macAddress")
            .or_else(|| self.discovered("macAddress"))
            .or_else(|| self.controller("macAddress"))
            .or_else(|| self.discovered("ownMacAddress"))
            .or_else(|| self.discovered("scannedMacAddress"))?;
        Some(normalize_mac(mac).map_or_else(
            || mac.to_string(),
            |mac| mac.to_uppercase().replace(':', "-"),
        ))
    }

    /// `getDeviceTypeFact`: the role a person gave it, else the one its evidence tells, else the
    /// one its controller does, by the project's name for that role.
    fn device_type(&self, roles: &RoleNames) -> Option<String> {
        if let Some(assigned) = self.column("roleName") {
            return Some(assigned.to_string());
        }
        let told = classify_device_role(&DeviceRoleSignals {
            sys_descr: self.answered("sysDescr", "sysDescr"),
            sys_object_id: self.answered("sysObjectId", "sysObjectId"),
            vendor: self.readings.stored_vendor(),
            model: self.model(),
            platform: None,
            name: self.column("name"),
            sys_name: self
                .answered("sysName", "sysName")
                .or_else(|| self.column("hostname")),
        })
        .or_else(|| role_key_of(self.controller("productType")?));
        self.column("roleKey")
            .or(told)
            .and_then(|key| roles.get(&key.to_lowercase()).cloned())
            .or_else(|| Some(role_label(told?)?.to_string()))
    }

    /// The model it answers, else its controller's word.
    fn model(&self) -> Option<&'a str> {
        self.answered("deviceModel", "model")
            .or_else(|| self.controller("model"))
    }

    /// `getSystemLocation`: the place the device was told, else the address its controller has.
    fn location(&self) -> Option<&'a str> {
        self.answered("sysLocation", "sysLocation")
            .filter(|place| !PLACEHOLDER_LOCATIONS.contains(&place.to_lowercase().as_str()))
            .or_else(|| self.controller("address"))
    }
}

/// The attributes of a device's item: what is known of it, under the keys the inventory shows
/// and a CMDB reads (`describeNetworkDevice`). What is not known is left out.
pub(crate) fn network_device_attributes(
    record: &Map<String, Value>,
    roles: &RoleNames,
) -> Map<String, Value> {
    let device = Device {
        record,
        readings: ManufacturerInputs::of_row(record),
    };
    let sys_descr = device.answered("sysDescr", "sysDescr");
    let described = parse_system_description(sys_descr.unwrap_or_default());
    let object_id = device
        .answered("sysObjectId", "sysObjectId")
        .map(|oid| oid.strip_prefix('.').unwrap_or(oid));
    let operating_system = object_id
        .and_then(|oid| {
            SYSTEMS_BY_OBJECT_ID
                .iter()
                .find(|(arc, _)| is_under(oid, arc))
                .map(|(_, system)| *system)
        })
        .or(described.operating_system)
        .or_else(|| {
            // Only the model a controller gave is told by the controller's own firmware.
            device
                .answered("deviceModel", "model")
                .is_none()
                .then(|| meraki_operating_system(device.controller("model")?))?
        });
    let owned = |text: Option<&str>| text.map(str::to_string);
    let dns_name = device.dns_name();
    [
        ("net.device.hostname", owned(device.column("hostname"))),
        ("host.name", device.hostname(dns_name.as_deref())),
        ("net.device.dns_name", dns_name),
        ("host.ip", owned(device.ip_address())),
        ("host.mac", device.mac_address()),
        ("device.manufacturer", device.readings.manufacturer()),
        (
            "device.model.name",
            owned(device.model()).or(described.model),
        ),
        (
            "host.serial_number",
            owned(
                device
                    .answered("serialNumber", "serialNumber")
                    .or_else(|| device.controller("serialNumber")),
            ),
        ),
        (
            "device.firmware.version",
            owned(
                device
                    .answered("firmwareVersion", "firmwareVersion")
                    .or_else(|| device.controller("firmwareVersion")),
            )
            .or(described.firmware_version),
        ),
        ("os.name", owned(operating_system)),
        (
            "os.version",
            owned(device.answered("softwareVersion", "softwareVersion"))
                .or(described.os_version)
                .or_else(|| meraki_firmware_release(device.controller("firmwareVersion")?)),
        ),
        ("os.description", owned(sys_descr)),
        ("device.type", device.device_type(roles)),
        ("device.location", owned(device.location())),
        ("oneuptime.site.name", owned(device.column("siteName"))),
    ]
    .into_iter()
    .filter_map(|(key, value)| {
        let value = value?;
        let value = js::trim(js::slice(
            js::trim(&value),
            MAX_DESCRIPTIVE_ATTRIBUTE_VALUE_LENGTH,
        ));
        (!value.is_empty()).then(|| (key.to_string(), Value::from(value)))
    })
    .collect()
}

#[cfg(test)]
mod tests;
