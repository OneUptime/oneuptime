//! Which host a managed device is (Node's `ManagedDeviceIdentity`): its name, else its serial
//! number, else its service's id of it. Two devices of a fleet with one name are told apart by
//! serial number, so each is its own host.

use super::sync::StoredDevice;
use std::collections::HashSet;

/// Serial numbers that are none (`PLACEHOLDER_SERIAL_NUMBERS`).
const PLACEHOLDER_SERIALS: [&str; 8] = [
    "unknown",
    "null",
    "none",
    "n/a",
    "na",
    "undefined",
    "serial",
    "0123456789abcdef",
];

/// `getUsableSerialNumber`: a serial number that tells a device apart, lower case.
pub fn usable_serial(serial: &str) -> Option<String> {
    let serial = serial.trim().to_lowercase();
    let is_none = serial.chars().all(|ch| ch == '0') || PLACEHOLDER_SERIALS.contains(&&*serial);
    (!is_none).then_some(serial)
}

/// `canonicalizeManagedDeviceIdentity`.
pub fn canonical(name: &str) -> String {
    name.trim().to_lowercase()
}

/// `getManagedDeviceFallbackHostName`: what tells a device apart from another of its name.
pub fn fallback_host_name(device: &StoredDevice) -> String {
    let serial = device.text("serialNumber");
    if usable_serial(serial).is_some() {
        serial.trim().to_string()
    } else {
        device.provider_device_id.trim().to_string()
    }
}

/// `getManagedDeviceHostName`.
pub fn host_name(device: &StoredDevice) -> String {
    let name = device.text("deviceName").trim();
    if name.is_empty() {
        fallback_host_name(device)
    } else {
        name.to_string()
    }
}

/// `getSharedManagedDeviceNames`: the names more than one of the devices in service has.
pub fn shared_names(devices: &[StoredDevice]) -> HashSet<String> {
    let mut seen = HashSet::new();
    devices
        .iter()
        .filter(|device| device.removed_at.is_none())
        .map(|device| canonical(&host_name(device)))
        .filter(|name| !name.is_empty() && !seen.insert(name.clone()))
        .collect()
}

/// `getManagedDeviceUniqueHostName`.
pub fn unique_host_name(device: &StoredDevice, shared: &HashSet<String>) -> String {
    let name = host_name(device);
    if !shared.contains(&canonical(&name)) {
        return name;
    }
    let fallback = fallback_host_name(device);
    if fallback.is_empty() {
        name
    } else {
        fallback
    }
}

/// `getManagedDeviceUniqueName`: what a person reads for it.
pub fn unique_name(device: &StoredDevice, shared: &HashSet<String>) -> String {
    let name = host_name(device);
    let host_name = unique_host_name(device, shared);
    if host_name == name {
        name
    } else {
        format!("{name} ({host_name})")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use serde_json::json;

    pub fn device(id: &str, name: &str, serial: &str) -> StoredDevice {
        StoredDevice {
            provider_device_id: id.to_string(),
            columns: json!({ "deviceName": name, "serialNumber": serial })
                .as_object()
                .cloned()
                .unwrap_or_default(),
            ..StoredDevice::default()
        }
    }

    #[test]
    fn two_devices_of_one_name_are_two_hosts() {
        let mut gone = device("d4", "Kiosk", "S4");
        gone.removed_at = Some(Utc::now());
        let fleet = [
            device("d1", "Till", "S1"),
            device("d2", " till ", "unknown"),
            device("d3", "Kiosk", "S3"),
            gone,
        ];
        let shared = shared_names(&fleet);
        assert_eq!(shared, HashSet::from(["till".to_string()]));
        let names: Vec<String> = fleet
            .iter()
            .map(|device| unique_name(device, &shared))
            .collect();
        assert_eq!(names, vec!["Till (S1)", "till (d2)", "Kiosk", "Kiosk"]);
    }

    #[test]
    fn a_device_without_a_name_is_its_serial_number_or_its_id() {
        assert_eq!(host_name(&device("d1", "", "S1")), "S1");
        assert_eq!(host_name(&device("d1", " ", "0000")), "d1");
        assert_eq!(usable_serial(" AbC "), Some("abc".to_string()));
        assert_eq!(usable_serial(""), None);
    }
}
