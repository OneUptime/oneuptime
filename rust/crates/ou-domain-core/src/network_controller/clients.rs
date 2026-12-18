//! The clients a Meraki network saw (`/networks/{id}/clients`), as Node's
//! `Meraki/MerakiClientList` reads them: each with the box and port it was last on.

use super::meraki::{meraki_text, normalize_mac};
use super::usage::{clean_mac, clean_serial, limits};
use chrono::{DateTime, Utc};
use serde_json::{Map, Value};
use std::collections::HashSet;
use std::net::IpAddr;

/// `ColumnLength.ShortText`.
const SHORT_TEXT: usize = 100;
const MAX_VLAN_TEXT_LENGTH: usize = 16;
const MAX_VLAN_ID: i64 = 4094;

/// A client of a Meraki network (`NetworkControllerClient`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ControllerClient {
    /// Its MAC, `aa:bb:cc:dd:ee:ff`.
    pub mac: String,
    /// Its address, an IP literal, or empty.
    pub ip: String,
    /// Its name, or empty when Meraki only repeats its MAC or address.
    pub name: String,
    /// Who made it.
    pub manufacturer: String,
    /// Its VLAN.
    pub vlan_id: Option<i32>,
    /// The serial of the box it was last on.
    pub device_serial: String,
    /// The port, or the SSID of a wireless client.
    pub port: String,
    /// Whether it joined over the air.
    pub is_wireless: bool,
    /// When Meraki last saw it.
    pub last_seen_at: DateTime<Utc>,
}

/// Whether `text` is 1 to 9 digits (`WHOLE_NUMBER_PATTERN`).
fn is_whole_number(text: &str) -> bool {
    (1..=9).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `readClientVlanId`: 1 to 4094.
fn read_vlan_id(value: Option<&Value>) -> Option<i32> {
    let text = meraki_text(value, MAX_VLAN_TEXT_LENGTH);
    if !is_whole_number(&text) {
        return None;
    }
    let vlan: i64 = text.parse().ok()?;
    (1..=MAX_VLAN_ID)
        .contains(&vlan)
        .then(|| i32::try_from(vlan).ok())
        .flatten()
}

/// `readClientPort`: a port Meraki names by number only reads as "Port 7".
pub fn read_port(value: Option<&Value>) -> String {
    let text = meraki_text(value, SHORT_TEXT);
    if is_whole_number(&text) {
        format!("Port {text}")
    } else {
        text
    }
}

/// `readClientLastSeen`: seconds since the epoch, or a date; a time that is none, or is yet to
/// come, reads as now.
fn read_last_seen(value: Option<&Value>, now: DateTime<Utc>) -> DateTime<Utc> {
    let seconds = |seconds: f64| {
        let ms = seconds * 1000.0;
        (ms.is_finite() && ms > 0.0)
            .then(|| DateTime::<Utc>::from_timestamp_millis(ms as i64))
            .flatten()
    };
    let seen = match value {
        Some(Value::Number(number)) => number.as_f64().and_then(seconds),
        Some(Value::String(text)) => {
            let text = text.trim();
            if (1..=12).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit()) {
                text.parse::<f64>().ok().and_then(seconds)
            } else {
                DateTime::parse_from_rfc3339(text)
                    .ok()
                    .map(|at| at.with_timezone(&Utc))
            }
        }
        _ => None,
    };
    seen.filter(|at| at.timestamp_millis() > 0 && *at <= now)
        .unwrap_or(now)
}

/// Text that is an IP address, or empty.
pub fn read_address(value: Option<&Value>) -> String {
    let text = meraki_text(value, limits::CLIENT_IP);
    if text.parse::<IpAddr>().is_ok() {
        text
    } else {
        String::new()
    }
}

/// `readClientName`: a name that is the client's MAC or address is none.
fn read_name(value: Option<&Value>) -> String {
    let name = meraki_text(value, limits::CLIENT_NAME);
    if normalize_mac(&name).is_some() || name.parse::<IpAddr>().is_ok() {
        String::new()
    } else {
        name
    }
}

/// `readIsWireless`: what Meraki says, else a client with an SSID and no switch port.
fn read_is_wireless(client: &Map<String, Value>) -> bool {
    let connection = meraki_text(client.get("recentDeviceConnection"), 16);
    if !connection.is_empty() {
        return connection.eq_ignore_ascii_case("wireless");
    }
    !meraki_text(client.get("ssid"), SHORT_TEXT).is_empty()
        && meraki_text(client.get("switchport"), SHORT_TEXT).is_empty()
}

/// `readMerakiClients`: the clients with a MAC and a box, each once.
pub fn read_meraki_clients(values: &[Value], now: DateTime<Utc>) -> Vec<ControllerClient> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut clients = Vec::new();
    for client in values.iter().filter_map(Value::as_object) {
        let Some(mac) = normalize_mac(&clean_mac(client.get("mac"))) else {
            continue;
        };
        let device_serial = clean_serial(client.get("recentDeviceSerial"));
        if device_serial.is_empty() || !seen.insert(mac.clone()) {
            continue;
        }
        let is_wireless = read_is_wireless(client);
        clients.push(ControllerClient {
            mac,
            ip: read_address(client.get("ip")),
            name: read_name(client.get("description")),
            manufacturer: meraki_text(client.get("manufacturer"), limits::MANUFACTURER),
            vlan_id: read_vlan_id(client.get("vlan")),
            device_serial,
            port: if is_wireless {
                meraki_text(client.get("ssid"), SHORT_TEXT)
            } else {
                read_port(client.get("switchport"))
            },
            is_wireless,
            last_seen_at: read_last_seen(client.get("lastSeen"), now),
        });
    }
    clients
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> DateTime<Utc> {
        DateTime::from_timestamp(1_765_965_600, 0).unwrap_or_default()
    }

    #[test]
    fn a_client_is_read_with_the_port_it_is_on() {
        let clients = read_meraki_clients(
            &[
                json!({
                    "mac": "00-11-22-33-44-55", "ip": "10.0.0.9", "description": "printer",
                    "manufacturer": "HP", "vlan": "20", "recentDeviceSerial": "q2sw-0001",
                    "switchport": "7", "recentDeviceConnection": "Wired", "lastSeen": 1_765_965_000
                }),
                // The same MAC again, one with no box, one with no MAC: left out.
                json!({ "mac": "00:11:22:33:44:55", "recentDeviceSerial": "Q2SW-0002" }),
                json!({ "mac": "00:11:22:33:44:56" }),
                json!({ "ip": "10.0.0.10", "recentDeviceSerial": "Q2SW-0001" }),
            ],
            now(),
        );
        assert_eq!(
            clients,
            vec![ControllerClient {
                mac: "00:11:22:33:44:55".to_string(),
                ip: "10.0.0.9".to_string(),
                name: "printer".to_string(),
                manufacturer: "HP".to_string(),
                vlan_id: Some(20),
                device_serial: "Q2SW-0001".to_string(),
                port: "Port 7".to_string(),
                is_wireless: false,
                last_seen_at: DateTime::from_timestamp(1_765_965_000, 0).unwrap_or_default(),
            }]
        );
    }

    #[test]
    fn a_wireless_client_is_on_its_ssid_and_a_name_that_is_its_mac_is_none() {
        let clients = read_meraki_clients(
            &[json!({
                "mac": "00:11:22:33:44:55", "ip": "not an address",
                "description": "00:11:22:33:44:55", "vlan": 5000, "ssid": "Guests",
                "recentDeviceSerial": "Q2AP-0001", "lastSeen": "2999-01-01T00:00:00Z"
            })],
            now(),
        );
        assert_eq!(clients.len(), 1);
        let client = clients.first().cloned().unwrap_or_default();
        assert!(client.is_wireless);
        assert_eq!(client.port, "Guests");
        assert_eq!((client.name.as_str(), client.ip.as_str()), ("", ""));
        assert_eq!(client.vlan_id, None);
        // A time yet to come is now.
        assert_eq!(client.last_seen_at, now());
    }
}
