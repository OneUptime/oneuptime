//! The addresses that a poll learns of its device: the one its DNS name resolves to, and the MAC
//! address of one of its own ports (`recordResolvedAddress` and `recordOwnMacAddress` of the Node
//! server). The device's page shows them with who read them and when, naming rules name devices
//! by them, and a network controller's devices are matched by the MAC address.

use crate::network_device_walk::{iface_index, normalize_mac};
use chrono::{DateTime, Utc};
use ou_domain_core::infra_jobs::discovered_inventory::{
    merge_discovered_details, DiscoveredDetailsPatch, WhenHeld,
};
use ou_domain_core::network_import::details::{
    normalize_discovered_value, polled_value, read_time,
};
use ou_network_events::own_mac::{own_mac, Port};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::net::IpAddr;
use uuid::Uuid;

const IP_ADDRESS: &str = "ipAddress";
const OWN_MAC_ADDRESS: &str = "ownMacAddress";
/// How old the record of an address becomes before a poll that finds the same one dates it anew.
const ADDRESS_IS_FRESH_FOR_MS: i64 = 60 * 60 * 1000;

/// The name that a poll looked up, and the address it found.
pub(crate) fn name_looked_up(report: &Value) -> [String; 2] {
    [
        "/pingResponse/resolvedHost",
        "/pingResponse/resolvedAddress",
    ]
    .map(|said| {
        let said = report.pointer(said).and_then(Value::as_str);
        said.unwrap_or_default().to_string()
    })
}

/// A poll of a device, as far as its addresses go.
#[derive(Debug)]
pub(crate) struct PolledAddresses<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) device_id: Uuid,
    /// What the device is polled at.
    pub(crate) hostname: &'a str,
    /// What is recorded of it (`discoveredDetails`).
    pub(crate) details: Option<&'a Value>,
    pub(crate) probe_id: Uuid,
    pub(crate) received_at: DateTime<Utc>,
    /// Of [`name_looked_up`].
    pub(crate) looked_up: &'a [String; 2],
    /// The interfaces that it walked.
    pub(crate) interfaces: Option<&'a Value>,
}

impl PolledAddresses<'_> {
    /// Records what is new. The poll does not depend on it: a failure is in the log, and the next
    /// poll learns the same.
    pub(crate) async fn record(&self, pool: &PgPool) {
        let mut set = Map::new();
        let mut learned = |field: &str, value: &str, probe_name: Option<&str>| {
            let probe = (self.probe_id, probe_name);
            if let Some(entry) = polled_value(field, value, probe, self.received_at) {
                set.insert(field.to_string(), entry);
            }
        };
        if let Some(mac) = self.own_mac().filter(|mac| self.is_news(mac)) {
            learned(OWN_MAC_ADDRESS, &mac, None);
        }
        if let Some(address) = self.address().filter(|address| self.is_due(address)) {
            learned(IP_ADDRESS, &address, self.probe_name(pool).await.as_deref());
        }
        if set.is_empty() {
            return;
        }
        let patches = [DiscoveredDetailsPatch {
            device_id: self.device_id,
            set,
            unset: Vec::new(),
        }];
        let merged = merge_discovered_details(pool, self.project_id, &patches, WhenHeld::Leave);
        if let Err(err) = merged.await {
            tracing::error!(
                "Failed to record the addresses that a poll learned of network device {}: {err}",
                self.device_id
            );
        }
    }

    /// The MAC address of one of its own ports, the same one in every poll.
    fn own_mac(&self) -> Option<String> {
        let interfaces = self.interfaces.and_then(Value::as_array)?;
        let ports: Vec<(u32, String, Option<u32>)> = interfaces
            .iter()
            .filter_map(|interface| {
                let mac = interface.get("macAddress").and_then(Value::as_str)?;
                let kind = interface.get("interfaceType").and_then(Value::as_u64);
                Some((
                    u32::try_from(iface_index(interface)?).ok()?,
                    normalize_mac(mac)?,
                    kind.and_then(|kind| u32::try_from(kind).ok()),
                ))
            })
            .collect();
        let ports: Vec<Port<'_>> = ports
            .iter()
            .map(|(index, mac, interface_type)| Port {
                index: *index,
                mac,
                interface_type: *interface_type,
            })
            .collect();
        own_mac(&ports).map(str::to_string)
    }

    /// The address of a device that is polled at a name, when the probe looked up that name and
    /// not one that the device had when the poll began.
    fn address(&self) -> Option<String> {
        let polled_at = self.hostname.trim();
        let [name, address] = self.looked_up;
        let is_its_name = !polled_at.is_empty()
            && polled_at.parse::<IpAddr>().is_err()
            && name.trim().to_lowercase() == polled_at.to_lowercase();
        normalize_discovered_value(IP_ADDRESS, is_its_name.then_some(address.as_str()))
    }

    /// Whether the MAC address is another one than is recorded. Nothing shows when it was read,
    /// so the same one is not written again.
    fn is_news(&self, mac: &str) -> bool {
        self.recorded(OWN_MAC_ADDRESS) != Some(mac)
            && self.age_of(OWN_MAC_ADDRESS).is_none_or(|age| age >= 0)
    }

    /// Whether the address is another one than is recorded, or was recorded a while ago.
    fn is_due(&self, address: &str) -> bool {
        self.age_of(IP_ADDRESS).is_none_or(|age| {
            let is_another = self.recorded(IP_ADDRESS) != Some(address);
            age >= if is_another {
                0
            } else {
                ADDRESS_IS_FRESH_FOR_MS
            }
        })
    }

    fn recorded(&self, field: &str) -> Option<&str> {
        self.details?.get(field)?.get("value")?.as_str()
    }

    /// How long before this poll `field` was read: less than nothing when a later poll, whose
    /// report came first, read it.
    fn age_of(&self, field: &str) -> Option<i64> {
        Some(self.received_at.timestamp_millis() - read_time(self.details, field)?)
    }

    async fn probe_name(&self, pool: &PgPool) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(r#"SELECT "name" FROM "Probe" WHERE "_id" = $1"#)
            .bind(self.probe_id)
            .fetch_optional(pool)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!("Failed to read the name of probe {}: {err}", self.probe_id);
                None
            })
            .flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A poll, received at 12:00, of a device at `hostname` that has `details`.
    fn poll<'a>(
        hostname: &'a str,
        details: Option<&'a Value>,
        looked_up: &'a [String; 2],
    ) -> PolledAddresses<'a> {
        PolledAddresses {
            project_id: Uuid::nil(),
            device_id: Uuid::nil(),
            hostname,
            details,
            probe_id: Uuid::nil(),
            received_at: DateTime::from_timestamp(1_798_113_600, 0).unwrap_or_default(),
            looked_up,
            interfaces: None,
        }
    }

    #[test]
    fn the_address_of_a_device_is_the_one_of_the_name_it_is_polled_at() {
        let looked_up = |name: &str, address: &str| [name.to_string(), address.to_string()];
        for (hostname, name, address, learned) in [
            ("Edge.example.com ", "edge.example.com", "192.0.2.7", true),
            ("edge.example.com", "edge.example.com", "2001:db8::7", true),
            // Somebody gave it another name while it was polled.
            ("edge.example.com", "old.example.com", "192.0.2.7", false),
            (
                "edge.example.com",
                "edge.example.com",
                "not an address",
                false,
            ),
            // It is polled at its address already.
            ("192.0.2.7", "192.0.2.7", "192.0.2.7", false),
            ("", "", "192.0.2.7", false),
        ] {
            let looked_up = looked_up(name, address);
            let expected = learned.then(|| address.to_string());
            assert_eq!(
                poll(hostname, None, &looked_up).address(),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn what_is_recorded_already_is_written_again_only_for_its_date() {
        let looked_up = [String::new(), String::new()];
        for (read_at, same_mac, other_mac, same_address, other_address) in [
            ("2026-12-24T11:59:00.000Z", false, true, false, true),
            ("2026-12-24T11:00:00.000Z", false, true, true, true),
            // A later poll whose report came before this one.
            ("2026-12-24T12:00:01.000Z", false, false, false, false),
        ] {
            let read = |value: &str| json!({ "value": value, "readAt": read_at });
            let details = json!({
                "ownMacAddress": read("00:aa:00:00:00:01"), "ipAddress": read("192.0.2.7"),
            });
            let poll = poll("edge.example.com", Some(&details), &looked_up);
            assert_eq!(poll.is_news("00:aa:00:00:00:01"), same_mac, "{read_at}");
            assert_eq!(poll.is_news("00:aa:00:00:00:02"), other_mac, "{read_at}");
            assert_eq!(poll.is_due("192.0.2.7"), same_address, "{read_at}");
            assert_eq!(poll.is_due("192.0.2.8"), other_address, "{read_at}");
        }
        let nothing = poll("edge.example.com", None, &looked_up);
        assert!(nothing.is_news("00:aa:00:00:00:01") && nothing.is_due("192.0.2.7"));
    }
}
