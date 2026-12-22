//! What a connection's last read did, as its page reads it from `lastPullResult` (Node's
//! `DeviceManagementReadSummary`).

use crate::cloud_savings::cloud::FailureKind;
use crate::network_controller::summary::{failure_kind_word, ReadStatus};
use serde_json::{json, Map, Value};

/// The warnings kept (`MAX_DEVICE_MANAGEMENT_READ_WARNINGS`).
const MAX_WARNINGS: usize = 10;

/// A read's summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetSummary {
    /// How it went.
    pub status: ReadStatus,
    /// The tenant or server.
    pub tenant: String,
    /// What the signed-in user is, where the service says.
    pub role: String,
    /// The devices listed.
    pub device_count: u64,
    /// Those online.
    pub online_count: u64,
    /// Those offline.
    pub offline_count: u64,
    /// Those new.
    pub added_count: u64,
    /// Those that changed.
    pub changed_count: u64,
    /// Those gone.
    pub removed_count: u64,
    /// The groups.
    pub group_count: u64,
    /// The devices whose host something else told of.
    pub matched_host_count: u64,
    /// Those whose apps were read.
    pub apps_read_device_count: u64,
    /// Those whose apps are still to be read.
    pub apps_waiting_device_count: u64,
    /// Whether the list was whole.
    pub is_device_list_complete: bool,
    /// The requests made.
    pub request_count: u64,
    /// Whether the service asked for fewer.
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

impl FleetSummary {
    /// What a failed read keeps of the last one: what it knew of the fleet.
    pub fn previous(value: Option<&Value>) -> Self {
        let empty = Map::new();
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
            super::device::number(summary.get(key))
                .filter(|count| *count > 0.0)
                .map_or(0, |count| count as u64)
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
            tenant: text("tenant"),
            role: text("role"),
            device_count: count("deviceCount"),
            online_count: count("onlineCount"),
            offline_count: count("offlineCount"),
            added_count: 0,
            changed_count: 0,
            removed_count: 0,
            group_count: count("groupCount"),
            matched_host_count: count("matchedHostCount"),
            apps_read_device_count: 0,
            apps_waiting_device_count: count("appsWaitingDeviceCount"),
            is_device_list_complete: false,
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
        let warnings: Vec<&String> = self.warnings.iter().take(MAX_WARNINGS).collect();
        let mut summary = json!({
            "status": self.status.as_str(),
            "tenant": self.tenant,
            "deviceCount": self.device_count,
            "onlineCount": self.online_count,
            "offlineCount": self.offline_count,
            "addedCount": self.added_count,
            "changedCount": self.changed_count,
            "removedCount": self.removed_count,
            "groupCount": self.group_count,
            "matchedHostCount": self.matched_host_count,
            "appsReadDeviceCount": self.apps_read_device_count,
            "appsWaitingDeviceCount": self.apps_waiting_device_count,
            "isDeviceListComplete": self.is_device_list_complete,
            "requestCount": self.request_count,
            "wasRateLimited": self.was_rate_limited,
            "warnings": warnings,
            "durationMs": self.duration_ms,
            "finishedAt": self.finished_at,
        });
        if !self.role.is_empty() {
            summary["role"] = json!(self.role);
        }
        if let Some(kind) = self.failure_kind {
            summary["failureKind"] = json!(failure_kind_word(kind));
        }
        summary
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_read_keeps_what_the_last_one_knew_of_the_fleet() {
        let last = json!({
            "status": "success", "tenant": "acme", "role": "Viewer", "deviceCount": 12,
            "onlineCount": 9, "addedCount": 3, "warnings": ["old"], "requestCount": 40,
            "appsWaitingDeviceCount": 2, "finishedAt": "then"
        });
        let mut summary = FleetSummary::previous(Some(&last));
        summary.failure_kind = Some(FailureKind::Permission);
        let kept = summary.to_json();
        assert_eq!(kept["status"], "failed");
        assert_eq!(
            (&kept["tenant"], &kept["role"]),
            (&json!("acme"), &json!("Viewer"))
        );
        assert_eq!(
            (&kept["deviceCount"], &kept["onlineCount"]),
            (&json!(12), &json!(9))
        );
        assert_eq!(kept["appsWaitingDeviceCount"], 2);
        assert_eq!(
            (&kept["addedCount"], &kept["requestCount"]),
            (&json!(0), &json!(0))
        );
        assert_eq!(kept["failureKind"], "permission");
        assert_eq!(kept["warnings"], json!([]));
        // What the one-call read before this wrote is no summary.
        let former = json!({ "status": "ok", "deviceCount": 5 });
        assert_eq!(FleetSummary::previous(Some(&former)).device_count, 0);
    }
}
