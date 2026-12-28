//! What a connection's last read did, as its page reads it from `lastPullResult` (Node's
//! `Types/NetworkController/NetworkControllerReadSummary`).
//!
//! What a read could not find out stays as the last one that could said it, so a failed read
//! does not make the page forget the organization.

use super::matching::{DeviceAddVerdict, ADDABLE_CONTROLLER_PRODUCT_TYPES};
use super::meraki::ControllerDevice;
use super::reader::MAX_READ_WARNINGS;
use crate::cloud_savings::cloud::FailureKind;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

/// How a read went (`NetworkControllerReadStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadStatus {
    /// Everything due was read.
    Success,
    /// The next read carries on.
    Partial,
    /// Nothing was read.
    Failed,
}

impl ReadStatus {
    /// As the summary keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Failed => "failed",
        }
    }
}

/// A failure's kind as the pages name it (`LlmConnectionFailureKind`).
pub fn failure_kind_word(kind: FailureKind) -> &'static str {
    match kind {
        FailureKind::Authentication => "authentication",
        FailureKind::Permission => "permission",
        FailureKind::Settings => "settings",
        FailureKind::RateLimited => "rate-limited",
        FailureKind::Unavailable => "unavailable",
        FailureKind::Other => "other",
    }
}

/// How many of a kind of device are not added, and why
/// (`NetworkControllerUnaddedDeviceCount`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Unadded {
    addable: u64,
    without_address: u64,
    taken: u64,
    archived: u64,
}

/// `countUnaddedControllerDevices`: what Add Devices offers, kind by kind.
pub fn count_unadded(
    devices: &[ControllerDevice],
    verdicts: &HashMap<String, DeviceAddVerdict>,
) -> Value {
    let mut by_kind: HashMap<&str, Unadded> = HashMap::new();
    let mut seen: HashSet<&str> = HashSet::new();
    for device in devices.iter().filter(|device| seen.insert(&device.serial)) {
        let counted: fn(&mut Unadded) -> &mut u64 = match verdicts.get(&device.serial) {
            Some(DeviceAddVerdict::Addable) => |count| &mut count.addable,
            Some(DeviceAddVerdict::WithoutAddress) => |count| &mut count.without_address,
            Some(DeviceAddVerdict::Taken) => |count| &mut count.taken,
            Some(DeviceAddVerdict::Archived) => |count| &mut count.archived,
            Some(DeviceAddVerdict::NotOffered | DeviceAddVerdict::AlreadyHere) | None => continue,
        };
        *counted(by_kind.entry(&device.product_type).or_default()) += 1;
    }
    let counts: Vec<Value> = ADDABLE_CONTROLLER_PRODUCT_TYPES
        .iter()
        .filter_map(|kind| {
            let count = by_kind.get(kind)?;
            Some(json!({
                "productType": kind,
                "addable": count.addable,
                "withoutAddress": count.without_address,
                "taken": count.taken,
                "archived": count.archived,
            }))
        })
        .collect();
    Value::Array(counts)
}

/// A read's summary (`NetworkControllerReadSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadSummary {
    /// How it went.
    pub status: ReadStatus,
    /// The organization's name.
    pub organization_name: String,
    /// Its networks.
    pub network_count: u64,
    /// Its appliances.
    pub appliance_count: u64,
    /// Those that are devices here.
    pub matched_device_count: u64,
    /// Its devices, and those that are devices here.
    pub devices: Option<(u64, u64)>,
    /// The clients put on a port, and the boxes with clients that are no device here.
    pub clients: Option<(u64, u64)>,
    /// The devices with links.
    pub linked_device_count: Option<u64>,
    /// What Add Devices offers.
    pub unadded_devices: Option<Value>,
    /// The uplinks' windows read.
    pub uplink_windows: u64,
    /// Where the last one read ends.
    pub newest_uplink_at: Option<String>,
    /// The networks whose applications and clients were read.
    pub analytics_networks: u64,
    /// Those still waiting.
    pub analytics_networks_waiting: u64,
    /// Those Meraki keeps no applications for.
    pub traffic_analysis_off_networks: u64,
    /// The rows stored.
    pub rows_written: u64,
    /// The requests made.
    pub request_count: u64,
    /// Whether Meraki asked for fewer.
    pub was_rate_limited: bool,
    /// What the person should know.
    pub warnings: Vec<String>,
    /// Why it failed.
    pub failure_kind: Option<FailureKind>,
    /// How long it took.
    pub duration_ms: u64,
    /// When it ended.
    pub finished_at: String,
}

impl ReadSummary {
    /// The last read's, as far as the next one keeps it: what it knew of the organization.
    pub fn previous(value: Option<&Value>) -> Self {
        let empty = Map::new();
        // A summary with no status of a read's own is none.
        let summary = value
            .and_then(Value::as_object)
            .filter(|summary| {
                matches!(
                    summary.get("status").and_then(Value::as_str),
                    Some("success" | "partial" | "failed")
                )
            })
            .unwrap_or(&empty);
        let count = |key: &str| {
            summary
                .get(key)
                .filter(|value| !value.is_null())
                .map(|value| {
                    value
                        .as_f64()
                        .or_else(|| value.as_str()?.trim().parse().ok())
                        .filter(|number: &f64| number.is_finite() && *number > 0.0)
                        .map_or(0, |number| number as u64)
                })
        };
        let text = |key: &str| {
            summary
                .get(key)
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string()
        };
        Self {
            status: ReadStatus::Failed,
            organization_name: text("organizationName"),
            network_count: count("networkCount").unwrap_or(0),
            appliance_count: count("applianceCount").unwrap_or(0),
            matched_device_count: count("matchedDeviceCount").unwrap_or(0),
            devices: count("deviceCount").map(|devices| {
                let described = count("describedDeviceCount").unwrap_or(0);
                (devices, described.min(devices))
            }),
            clients: count("placedClientCount")
                .map(|placed| (placed, count("unplacedDeviceCount").unwrap_or(0))),
            linked_device_count: count("linkedDeviceCount"),
            unadded_devices: summary
                .get("unaddedDevices")
                .filter(|counts| counts.is_array())
                .cloned(),
            uplink_windows: 0,
            newest_uplink_at: Some(text("newestUplinkAt")).filter(|at| !at.is_empty()),
            analytics_networks: 0,
            analytics_networks_waiting: count("analyticsNetworksWaiting").unwrap_or(0),
            traffic_analysis_off_networks: count("trafficAnalysisOffNetworks").unwrap_or(0),
            rows_written: 0,
            request_count: 0,
            was_rate_limited: false,
            warnings: Vec::new(),
            failure_kind: None,
            duration_ms: 0,
            finished_at: String::new(),
        }
    }

    /// As `lastPullResult` keeps it.
    pub fn to_json(&self) -> Value {
        let mut summary = Map::new();
        let mut put = |key: &str, value: Value| {
            summary.insert(key.to_string(), value);
        };
        put("status", json!(self.status.as_str()));
        put("organizationName", json!(self.organization_name));
        put("networkCount", json!(self.network_count));
        put("applianceCount", json!(self.appliance_count));
        put("matchedDeviceCount", json!(self.matched_device_count));
        if let Some((devices, described)) = self.devices {
            put("deviceCount", json!(devices));
            put("describedDeviceCount", json!(described));
        }
        if let Some((placed, unplaced)) = self.clients {
            put("placedClientCount", json!(placed));
            put("unplacedDeviceCount", json!(unplaced));
        }
        if let Some(linked) = self.linked_device_count {
            put("linkedDeviceCount", json!(linked));
        }
        if let Some(unadded) = &self.unadded_devices {
            put("unaddedDevices", unadded.clone());
        }
        put("uplinkWindows", json!(self.uplink_windows));
        if let Some(at) = &self.newest_uplink_at {
            put("newestUplinkAt", json!(at));
        }
        put("analyticsNetworks", json!(self.analytics_networks));
        put(
            "analyticsNetworksWaiting",
            json!(self.analytics_networks_waiting),
        );
        put(
            "trafficAnalysisOffNetworks",
            json!(self.traffic_analysis_off_networks),
        );
        put("rowsWritten", json!(self.rows_written));
        put("requestCount", json!(self.request_count));
        put("wasRateLimited", json!(self.was_rate_limited));
        put(
            "warnings",
            json!(self
                .warnings
                .iter()
                .take(MAX_READ_WARNINGS)
                .collect::<Vec<_>>()),
        );
        if let Some(kind) = self.failure_kind {
            put("failureKind", json!(failure_kind_word(kind)));
        }
        put("durationMs", json!(self.duration_ms));
        put("finishedAt", json!(self.finished_at));
        Value::Object(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_keeps_what_the_last_one_knew() {
        let last = json!({
            "status": "success", "organizationName": "Acme", "networkCount": 4,
            "applianceCount": 2, "matchedDeviceCount": 1, "deviceCount": 9,
            "describedDeviceCount": 12, "placedClientCount": 30, "unplacedDeviceCount": 1,
            "linkedDeviceCount": 3, "unaddedDevices": [{ "productType": "switch", "addable": 2 }],
            "uplinkWindows": 5, "newestUplinkAt": "2026-12-17T10:00:00.000Z",
            "analyticsNetworks": 4, "analyticsNetworksWaiting": 1, "rowsWritten": 100,
            "requestCount": 20, "warnings": ["old"], "durationMs": 5, "finishedAt": "then"
        });
        let mut summary = ReadSummary::previous(Some(&last));
        summary.failure_kind = Some(FailureKind::RateLimited);
        let kept = summary.to_json();
        assert_eq!(kept["status"], "failed");
        assert_eq!(kept["organizationName"], "Acme");
        assert_eq!(kept["deviceCount"], 9);
        // No more are devices here than there are.
        assert_eq!(kept["describedDeviceCount"], 9);
        assert_eq!(kept["placedClientCount"], 30);
        assert_eq!(kept["unaddedDevices"], last["unaddedDevices"]);
        assert_eq!(kept["newestUplinkAt"], "2026-12-17T10:00:00.000Z");
        assert_eq!(kept["failureKind"], "rate-limited");
        // What the read itself did is not carried over.
        assert_eq!(kept["rowsWritten"], 0);
        assert_eq!(kept["uplinkWindows"], 0);
        assert_eq!(kept["warnings"], json!([]));
    }

    #[test]
    fn a_first_read_and_one_after_an_unreadable_summary_know_nothing() {
        for last in [None, Some(json!({ "status": "ok", "networkCount": 4 }))] {
            let summary = ReadSummary::previous(last.as_ref());
            assert_eq!(summary.network_count, 0);
            assert_eq!(summary.to_json().get("deviceCount"), None);
        }
    }

    #[test]
    fn what_is_not_added_is_counted_by_kind_in_the_order_offered() {
        let device = |serial: &str, kind: &str| ControllerDevice {
            serial: serial.to_string(),
            product_type: kind.to_string(),
            ..ControllerDevice::default()
        };
        let devices = [
            device("A", "camera"),
            device("B", "switch"),
            device("C", "switch"),
            device("C", "switch"),
            device("D", "wireless"),
            device("E", "sensor"),
        ];
        let verdicts = HashMap::from([
            ("A".to_string(), DeviceAddVerdict::WithoutAddress),
            ("B".to_string(), DeviceAddVerdict::Addable),
            ("C".to_string(), DeviceAddVerdict::Taken),
            ("D".to_string(), DeviceAddVerdict::AlreadyHere),
            ("E".to_string(), DeviceAddVerdict::NotOffered),
        ]);
        assert_eq!(
            count_unadded(&devices, &verdicts),
            json!([
                { "productType": "switch", "addable": 1, "withoutAddress": 0, "taken": 1, "archived": 0 },
                { "productType": "camera", "addable": 0, "withoutAddress": 1, "taken": 0, "archived": 0 },
            ])
        );
    }
}
